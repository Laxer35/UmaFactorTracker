//! Factor detection on the training-result and reroll-selection screens.

use std::{
    cell::RefCell,
    collections::{BTreeSet, HashMap},
    ffi::{c_char, c_void, CStr},
    mem,
    sync::{
        atomic::{AtomicPtr, AtomicUsize, Ordering},
        Mutex, OnceLock,
    },
};

use crate::{cstr, save_default, GetApi, State, Target, API, STATE};

type Ptr = *mut c_void;
type Setup = unsafe extern "C" fn(Ptr, Ptr, Ptr, Ptr, Ptr, Ptr);
type Plain = unsafe extern "C" fn(Ptr, Ptr);
type Index = unsafe extern "C" fn(Ptr, i32, Ptr, Ptr);

struct Host {
    get_class: unsafe extern "C" fn(*const c_void, *const c_char, *const c_char) -> Ptr,
    get_method_addr: unsafe extern "C" fn(Ptr, *const c_char, i32) -> Ptr,
    get_field: unsafe extern "C" fn(Ptr, *const c_char) -> Ptr,
    field_value: unsafe extern "C" fn(Ptr, Ptr, Ptr),
    string_new: unsafe extern "C" fn(*const c_char) -> Ptr,
    string_chars: unsafe extern "C" fn(Ptr) -> *const u16,
    string_length: unsafe extern "C" fn(Ptr) -> i32,
    object_class: unsafe extern "C" fn(Ptr) -> Ptr,
}

#[derive(Default)]
struct Game {
    name: usize,
    is_param: usize,
    is_proper: usize,
    is_chara: usize,
    name_field: usize,
    data_field: usize,
}

#[derive(Default, Clone, Copy)]
struct Tally { rows: u32, targets: u32, priority: u32, white: u32, white_targets: u32 }

impl Tally {
    fn summary(&self) -> String {
        format!("Targets {} (priority {}) / White {}, targeted {}",
            self.targets, self.priority, self.white, self.white_targets)
    }
}

static HOST: OnceLock<Host> = OnceLock::new();
static GAME: OnceLock<Game> = OnceLock::new();
static SETUP: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static PAGE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static LIST: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static INDEX: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static HOOKS: AtomicUsize = AtomicUsize::new(0);
static ROWS: AtomicUsize = AtomicUsize::new(0);
static LAST: Mutex<String> = Mutex::new(String::new());
static SEEN: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
static PAGES: OnceLock<Mutex<HashMap<usize, Tally>>> = OnceLock::new();

thread_local! { static CURRENT: RefCell<Tally> = RefCell::new(Tally::default()); }

unsafe fn sym<T: Copy>(p: Ptr) -> Option<T> {
    if p.is_null() { None } else { Some(mem::transmute_copy(&p)) }
}

unsafe fn install(get: GetApi) -> Option<()> {
    let api = |n: &CStr| get(n.as_ptr());
    let resolve: unsafe extern "C" fn(*const c_char) -> Ptr = sym(api(c"il2cpp_resolve_symbol"))?;
    let image: unsafe extern "C" fn(*const c_char) -> *const c_void = sym(api(c"il2cpp_get_assembly_image"))?;
    let instance: unsafe extern "C" fn() -> *const c_void = sym(api(c"hachimi_instance"))?;
    let interceptor: unsafe extern "C" fn(*const c_void) -> *const c_void = sym(api(c"hachimi_get_interceptor"))?;
    let hook: unsafe extern "C" fn(*const c_void, Ptr, Ptr) -> Ptr = sym(api(c"interceptor_hook"))?;

    let _ = HOST.set(Host {
        get_class: sym(api(c"il2cpp_get_class"))?,
        get_method_addr: sym(api(c"il2cpp_get_method_addr"))?,
        get_field: sym(api(c"il2cpp_get_field_from_name"))?,
        field_value: sym(api(c"il2cpp_get_field_value"))?,
        string_new: sym(api(c"il2cpp_string_new"))?,
        string_chars: sym(api(c"il2cpp_string_chars"))?,
        string_length: sym(api(c"il2cpp_string_length"))?,
        object_class: sym(resolve(c"il2cpp_object_get_class".as_ptr()))?,
    });
    let h = HOST.get()?;

    let img = image(c"umamusume.dll".as_ptr());
    if img.is_null() { return None; }
    let class = |n: &CStr| (h.get_class)(img, c"Gallop".as_ptr(), n.as_ptr());
    let row = class(c"PartsFactorListContent");
    let page = class(c"PartsSingleModeResultFactorListCarouselScrollItem");
    let list = class(c"PartsSingleModeResultFactorList");
    let select = class(c"PartsSingleModeResultFactorSelect");
    let master = class(c"MasterSuccessionFactor");
    if row.is_null() || page.is_null() || list.is_null() || select.is_null() || master.is_null() {
        return None;
    }
    let find_nested: unsafe extern "C" fn(Ptr, *const c_char) -> Ptr = sym(api(c"il2cpp_find_nested_class"))?;
    let factor = find_nested(master, c"SuccessionFactor".as_ptr());
    if factor.is_null() { return None; }

    let method = |k: Ptr, n: &CStr, args: i32| (h.get_method_addr)(k, n.as_ptr(), args);
    let game = Game {
        name: method(factor, c"DefaultNameOrUnique", 0) as usize,
        is_param: method(factor, c"IsParamFactor", 0) as usize,
        is_proper: method(factor, c"IsProperFactor", 0) as usize,
        is_chara: method(factor, c"IsCharaFactor", 0) as usize,
        name_field: (h.get_field)(row, c"_factorName".as_ptr()) as usize,
        data_field: (h.get_field)(page, c"_scrollItemData".as_ptr()) as usize,
    };
    if [game.name, game.is_param, game.is_proper, game.is_chara, game.name_field, game.data_field].contains(&0) {
        return None;
    }
    let _ = GAME.set(game);

    let manager = interceptor(instance());
    let add = |target: Ptr, replacement: Ptr, slot: &AtomicPtr<c_void>| {
        if target.is_null() { return; }
        let original = hook(manager, target, replacement);
        if !original.is_null() {
            slot.store(original, Ordering::Release);
            HOOKS.fetch_add(1, Ordering::Relaxed);
        }
    };
    add(method(row, c"SetupForResult", 4), on_setup as Setup as Ptr, &SETUP);
    add(method(page, c"UpdateFactorList", 0), on_page as Plain as Ptr, &PAGE);
    add(method(list, c"CreateFactorList", 0), on_list as Plain as Ptr, &LIST);
    add(method(select, c"OnUpdateIndex", 2), on_index as Index as Ptr, &INDEX);
    Some(())
}

pub fn init(get: GetApi) {
    if unsafe { install(get) }.is_none() {
        *LAST.lock().unwrap_or_else(|e| e.into_inner()) =
            "Detection setup failed: a game class or Hachimi function was not found.".into();
    }
}

unsafe fn string(s: Ptr) -> String {
    let Some(h) = HOST.get() else { return String::new(); };
    if s.is_null() { return String::new(); }
    let len = (h.string_length)(s).max(0) as usize;
    let chars = (h.string_chars)(s);
    if chars.is_null() { return String::new(); }
    String::from_utf16_lossy(std::slice::from_raw_parts(chars, len))
}

/// Ignores spaces and the ○/◎ suffix so targets are easier to type.
fn key(name: &str) -> String {
    name.chars().filter(|c| !c.is_whitespace() && !matches!(c, '○' | '◎')).collect::<String>().to_lowercase()
}

unsafe fn mark(row: Ptr, factor: Ptr) {
    let (Some(h), Some(g), Some(lock)) = (HOST.get(), GAME.get(), STATE.get()) else { return; };
    if row.is_null() || factor.is_null() { return; }

    let get_name: unsafe extern "C" fn(Ptr, Ptr) -> Ptr = mem::transmute(g.name);
    let flag = |addr: usize| {
        let f: unsafe extern "C" fn(Ptr, Ptr) -> bool = mem::transmute(addr);
        f(factor, std::ptr::null_mut())
    };
    let name = string(get_name(factor, std::ptr::null_mut()));
    let white = !flag(g.is_param) && !flag(g.is_proper) && !flag(g.is_chara);

    let priority = {
        let state = lock.lock().unwrap_or_else(|e| e.into_inner());
        if !state.config.detection_enabled { return; }
        let wanted = key(&name);
        state.config.targets.iter().find(|t| key(&t.name) == wanted).map(|t| t.prioritised)
    };

    ROWS.fetch_add(1, Ordering::Relaxed);
    if white && !name.is_empty() {
        SEEN.lock().unwrap_or_else(|e| e.into_inner()).insert(name);
    }
    CURRENT.with(|c| {
        let mut t = c.borrow_mut();
        t.rows += 1;
        if white { t.white += 1; }
        if let Some(p) = priority {
            t.targets += 1;
            if p { t.priority += 1; }
            if white { t.white_targets += 1; }
        }
    });

    let Some(priority) = priority else { return; };
    let mut text: Ptr = std::ptr::null_mut();
    (h.field_value)(row, g.name_field as Ptr, (&mut text as *mut Ptr).cast());
    if text.is_null() { return; }
    let class = (h.object_class)(text);
    let get_text = (h.get_method_addr)(class, c"get_text".as_ptr(), 0);
    let set_text = (h.get_method_addr)(class, c"set_text".as_ptr(), 1);
    let set_rich = (h.get_method_addr)(class, c"set_supportRichText".as_ptr(), 1);
    if get_text.is_null() || set_text.is_null() { return; }

    if !set_rich.is_null() {
        let f: unsafe extern "C" fn(Ptr, bool, Ptr) = mem::transmute(set_rich);
        f(text, true, std::ptr::null_mut());
    }
    let read: unsafe extern "C" fn(Ptr, Ptr) -> Ptr = mem::transmute(get_text);
    let write: unsafe extern "C" fn(Ptr, Ptr, Ptr) = mem::transmute(set_text);
    let colour = if priority { "#FF8C00" } else { "#1DAA33" };
    let shown = string(read(text, std::ptr::null_mut()));
    let value = cstr(&format!("{shown} <color={colour}>✔</color>"));
    let managed = (h.string_new)(value.as_ptr());
    if !managed.is_null() { write(text, managed, std::ptr::null_mut()); }
}

unsafe extern "C" fn on_setup(this: Ptr, factor: Ptr, info: Ptr, order: Ptr, click: Ptr, method: Ptr) {
    let p = SETUP.load(Ordering::Acquire);
    if p.is_null() { return; }
    let original: Setup = mem::transmute(p);
    original(this, factor, info, order, click, method);
    mark(this, factor);
}

fn announce(t: Tally) {
    if t.rows == 0 { return; }
    let summary = t.summary();
    *LAST.lock().unwrap_or_else(|e| e.into_inner()) = summary.clone();
    if let Some(api) = API.get() {
        let text = cstr(&summary);
        unsafe { (api.notify)(text.as_ptr()); }
    }
}

unsafe fn collect(original: &AtomicPtr<c_void>, this: Ptr, method: Ptr) -> Option<Tally> {
    let p = original.load(Ordering::Acquire);
    if p.is_null() { return None; }
    let f: Plain = mem::transmute(p);
    CURRENT.with(|c| *c.borrow_mut() = Tally::default());
    f(this, method);
    Some(CURRENT.with(|c| *c.borrow()))
}

/// One page of the reroll selection screen has been built.
unsafe extern "C" fn on_page(this: Ptr, method: Ptr) {
    let Some(tally) = collect(&PAGE, this, method) else { return; };
    let (Some(h), Some(g)) = (HOST.get(), GAME.get()) else { return; };
    let mut data: Ptr = std::ptr::null_mut();
    (h.field_value)(this, g.data_field as Ptr, (&mut data as *mut Ptr).cast());
    let pages = PAGES.get_or_init(Default::default);
    pages.lock().unwrap_or_else(|e| e.into_inner()).insert(data as usize, tally);
}

/// The single result list has been built.
unsafe extern "C" fn on_list(this: Ptr, method: Ptr) {
    if let Some(tally) = collect(&LIST, this, method) { announce(tally); }
}

/// The player moved to another reroll page.
unsafe extern "C" fn on_index(this: Ptr, index: i32, data: Ptr, method: Ptr) {
    let p = INDEX.load(Ordering::Acquire);
    if p.is_null() { return; }
    let original: Index = mem::transmute(p);
    original(this, index, data, method);
    let tally = PAGES.get().and_then(|m| {
        m.lock().unwrap_or_else(|e| e.into_inner()).get(&(data as usize)).copied()
    });
    if let Some(t) = tally { announce(t); }
}

/// Detection results and one-tap target adding, drawn inside the tracker window.
pub unsafe fn draw(ui: Ptr, state: &mut State) {
    let Some(api) = API.get() else { return; };
    (api.heading)(ui, c"Results".as_ptr());
    let info = cstr(&format!("Hooks installed: {}/4, factor rows read: {}",
        HOOKS.load(Ordering::Relaxed), ROWS.load(Ordering::Relaxed)));
    (api.label)(ui, info.as_ptr());
    let last = cstr(&LAST.lock().unwrap_or_else(|e| e.into_inner()));
    (api.label)(ui, last.as_ptr());

    (api.heading)(ui, c"Add from seen factors".as_ptr());
    let seen: Vec<String> = SEEN.lock().unwrap_or_else(|e| e.into_inner()).iter().cloned().collect();
    for (i, name) in seen.iter().enumerate() {
        if state.config.targets.iter().any(|t| key(&t.name) == key(name)) { continue; }
        let label = cstr(name);
        (api.label)(ui, label.as_ptr());
        let normal = cstr(&format!("Add##seen_{i}"));
        let important = cstr(&format!("Add as priority##seen_{i}"));
        let a = (api.small_button)(ui, normal.as_ptr());
        let b = (api.small_button)(ui, important.as_ptr());
        if a || b {
            state.config.targets.push(Target { name: name.clone(), prioritised: b });
            save_default(&state.config);
        }
    }
}
