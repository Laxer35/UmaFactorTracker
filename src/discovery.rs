//! Read-only IL2CPP metadata dump: lists factor/succession classes, fields and
//! methods so the real JP names can be used for scanning. Installs no hooks.

use std::{
    ffi::{c_char, c_void, CStr},
    fmt::Write as _,
    fs, mem,
    path::PathBuf,
    sync::{Mutex, OnceLock},
};

type GetApi = extern "C" fn(*const c_char) -> *mut c_void;
type Ptr = *mut c_void;
type Name = unsafe extern "C" fn(Ptr) -> *const c_char;
type Get = unsafe extern "C" fn(Ptr) -> Ptr;
type Iter = unsafe extern "C" fn(Ptr, *mut Ptr) -> Ptr;

macro_rules! symbols {
    ($($field:ident: $ty:ty),* $(,)?) => {
        struct Syms { $($field: $ty),* }
        unsafe fn load(get: GetApi) -> Result<Syms, String> {
            let api = get(c"il2cpp_resolve_symbol".as_ptr());
            if api.is_null() { return Err("il2cpp_resolve_symbol is unavailable".into()); }
            let resolve: unsafe extern "C" fn(*const c_char) -> Ptr = mem::transmute(api);
            let host = |n: &CStr| get(n.as_ptr());
            let il2cpp = |n: &CStr| resolve(n.as_ptr());
            Ok(Syms { $($field: {
                let name = concat!(stringify!($field), "\0");
                let name = CStr::from_bytes_with_nul(name.as_bytes()).map_err(|e| e.to_string())?;
                // Hachimi wrappers first, then raw IL2CPP exports.
                let p = if name.to_bytes() == b"il2cpp_class_get_methods"
                    || name.to_bytes() == b"il2cpp_get_assembly_image"
                    || name.to_bytes() == b"il2cpp_get_main_thread"
                    || name.to_bytes() == b"il2cpp_schedule_on_thread"
                { host(name) } else { il2cpp(name) };
                if p.is_null() { return Err(format!("Missing symbol: {}", stringify!($field))); }
                mem::transmute_copy::<Ptr, $ty>(&p)
            }),* })
        }
    };
}

symbols! {
    il2cpp_get_assembly_image: unsafe extern "C" fn(*const c_char) -> Ptr,
    il2cpp_get_main_thread: unsafe extern "C" fn() -> Ptr,
    il2cpp_schedule_on_thread: unsafe extern "C" fn(Ptr, unsafe extern "C" fn()),
    il2cpp_class_get_methods: Iter,
    il2cpp_image_get_class_count: unsafe extern "C" fn(Ptr) -> usize,
    il2cpp_image_get_class: unsafe extern "C" fn(Ptr, usize) -> Ptr,
    il2cpp_class_get_name: Name,
    il2cpp_class_get_namespace: Name,
    il2cpp_class_get_declaring_type: Get,
    il2cpp_class_get_parent: Get,
    il2cpp_class_get_fields: Iter,
    il2cpp_field_get_name: Name,
    il2cpp_field_get_type: Get,
    il2cpp_field_get_offset: unsafe extern "C" fn(Ptr) -> usize,
    il2cpp_method_get_name: Name,
    il2cpp_method_get_param_count: unsafe extern "C" fn(Ptr) -> u32,
    il2cpp_method_get_param: unsafe extern "C" fn(Ptr, u32) -> Ptr,
    il2cpp_method_get_return_type: Get,
    il2cpp_type_get_name: unsafe extern "C" fn(Ptr) -> *mut c_char,
    il2cpp_free: unsafe extern "C" fn(Ptr),
}

static SYMS: OnceLock<Result<Syms, String>> = OnceLock::new();
static OUT: OnceLock<PathBuf> = OnceLock::new();
static STATUS: Mutex<String> = Mutex::new(String::new());

fn set_status(s: impl Into<String>) {
    *STATUS.lock().unwrap_or_else(|e| e.into_inner()) = s.into();
}

pub fn status() -> String {
    STATUS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn init(get: GetApi, base_dir: PathBuf) {
    let _ = SYMS.set(unsafe { load(get) });
    let _ = OUT.set(base_dir.join("uma_factor_dump.txt"));
}

/// Called from the GUI thread; the dump itself runs on Unity's main thread.
pub fn start() {
    match SYMS.get() {
        Some(Ok(s)) => unsafe {
            let thread = (s.il2cpp_get_main_thread)();
            if thread.is_null() { return set_status("Unity main thread not found."); }
            set_status("Dumping... (if this never changes, check the Hachimi log)");
            (s.il2cpp_schedule_on_thread)(thread, run);
        },
        Some(Err(e)) => set_status(e.clone()),
        None => set_status("Dump is not initialised."),
    }
}

unsafe fn text(p: *const c_char) -> String {
    if p.is_null() { String::new() } else { CStr::from_ptr(p).to_string_lossy().into_owned() }
}

unsafe fn type_name(s: &Syms, t: Ptr) -> String {
    if t.is_null() { return "?".into(); }
    let p = (s.il2cpp_type_get_name)(t);
    let out = text(p);
    if !p.is_null() { (s.il2cpp_free)(p.cast()); }
    out
}

unsafe fn full_name(s: &Syms, class: Ptr) -> String {
    let mut name = text((s.il2cpp_class_get_name)(class));
    let mut outer = class;
    loop {
        let parent = (s.il2cpp_class_get_declaring_type)(outer);
        if parent.is_null() { break; }
        outer = parent;
        name = format!("{}.{name}", text((s.il2cpp_class_get_name)(outer)));
    }
    let ns = text((s.il2cpp_class_get_namespace)(outer));
    if ns.is_empty() { name } else { format!("{ns}.{name}") }
}

unsafe extern "C" fn run() {
    let Some(Ok(s)) = SYMS.get() else { return; };
    let Some(path) = OUT.get() else { return; };
    let image = (s.il2cpp_get_assembly_image)(c"umamusume.dll".as_ptr());
    if image.is_null() { return set_status("umamusume.dll not found."); }

    let mut out = String::new();
    let mut found = 0;
    for i in 0..(s.il2cpp_image_get_class_count)(image) {
        let class = (s.il2cpp_image_get_class)(image, i);
        if class.is_null() { continue; }
        let name = full_name(s, class);
        if !name.contains("Factor") && !name.contains("Succession") { continue; }
        found += 1;

        let parent = (s.il2cpp_class_get_parent)(class);
        let parent = if parent.is_null() { String::new() } else { full_name(s, parent) };
        let _ = writeln!(out, "\nCLASS {name} : {parent}");

        let mut iter: Ptr = std::ptr::null_mut();
        loop {
            let field = (s.il2cpp_class_get_fields)(class, &mut iter);
            if field.is_null() { break; }
            let _ = writeln!(out, "  F 0x{:X} {} {}",
                (s.il2cpp_field_get_offset)(field),
                type_name(s, (s.il2cpp_field_get_type)(field)),
                text((s.il2cpp_field_get_name)(field)));
        }

        let mut iter: Ptr = std::ptr::null_mut();
        loop {
            let method = (s.il2cpp_class_get_methods)(class, &mut iter);
            if method.is_null() { break; }
            let params: Vec<String> = (0..(s.il2cpp_method_get_param_count)(method))
                .map(|n| type_name(s, (s.il2cpp_method_get_param)(method, n)))
                .collect();
            let _ = writeln!(out, "  M {} {}({})",
                type_name(s, (s.il2cpp_method_get_return_type)(method)),
                text((s.il2cpp_method_get_name)(method)),
                params.join(", "));
        }
    }

    match fs::write(path, out) {
        Ok(()) => set_status(format!("Saved {found} classes to {}", path.display())),
        Err(e) => set_status(format!("Could not write {}: {e}", path.display())),
    }
} 
