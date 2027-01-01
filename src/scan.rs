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

struct Game {
    name: usize,
    is_param: usize,
    is_proper: usize,
    is_chara: usize,
    name_field: usize,
}

/// Lookups used only by the on-screen panel; checkmarks work without them.
struct Panel {
    data_field: usize,
    info_field: usize,
    model_field: usize,
    select_root_field: usize,
    result_root_field: usize,
    instantiate: usize,
    instantiate_takes_bool: bool,
    find: usize,
    get_component: usize,
    set_name: usize,
    text_type: usize,
    outline_type: usize,
    get_game_object: usize,
    game_get_component: usize,
    add_component: usize,
    game_object_find: usize,
}

#[derive(Default, Clone)]
struct Tally {
    targets: u32,
    white: u32,
    white_targets: u32,
    priority_white_targets: u32,
    priority_names: Vec<String>,
    normal_names: Vec<String>,
    factor_names: Vec<String>,
    white_factors: Vec<String>,
}

impl Tally {
    fn summary(&self) -> String {
        format!("Targets {} (priority {}) / White {}, targeted {}",
            self.targets, self.priority_names.len(), self.white, self.white_targets)
    }
}

static HOST: OnceLock<Host> = OnceLock::new();
static GAME: OnceLock<Game> = OnceLock::new();
static PANEL: OnceLock<Panel> = OnceLock::new();
static PROBLEMS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static SETUP: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static PAGE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static LIST: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static INDEX: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static SHOWN: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static BUTTON: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static TEMPLATE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static PANEL_OBJECT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static RESULT: Mutex<Option<Tally>> = Mutex::new(None);
static ACTIVE: Mutex<Option<Tally>> = Mutex::new(None);
static HOOKS: AtomicUsize = AtomicUsize::new(0);
static ROWS: AtomicUsize = AtomicUsize::new(0);
static LAST: Mutex<String> = Mutex::new(String::new());
static SEEN: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
static PAGES: OnceLock<Mutex<HashMap<usize, Tally>>> = OnceLock::new();
// Current visible factor-row labels and their unmodified text, keyed by Unity object address.
static MARKS: OnceLock<Mutex<HashMap<usize, (usize, String, String)>>> = OnceLock::new();

thread_local! { static CURRENT: RefCell<Tally> = RefCell::new(Tally::default()); }

unsafe fn sym<T: Copy>(p: Ptr) -> Option<T> {
    if p.is_null() { None } else { Some(mem::transmute_copy(&p)) }
}

static LOG: OnceLock<std::path::PathBuf> = OnceLock::new();

/// Written straight to disk, so the last line survives a game crash.
fn step(what: &str) {
    use std::io::Write;
    let Some(path) = LOG.get() else { return; };
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{what}");
    }
}

fn panel_enabled() -> bool {
    STATE.get().map_or(false, |lock| {
        let state = lock.lock().unwrap_or_else(|e| e.into_inner());
        state.config.detection_enabled && state.config.show_counts
    })
}

fn problem(what: impl Into<String>) {
    PROBLEMS.lock().unwrap_or_else(|e| e.into_inner()).push(what.into());
}

struct Meta {
    methods: unsafe extern "C" fn(Ptr, *mut Ptr) -> Ptr,
    parent: unsafe extern "C" fn(Ptr) -> Ptr,
    method_name: unsafe extern "C" fn(Ptr) -> *const c_char,
    param_count: unsafe extern "C" fn(Ptr) -> u32,
    param: unsafe extern "C" fn(Ptr, u32) -> Ptr,
    type_name: unsafe extern "C" fn(Ptr) -> *mut c_char,
    free: unsafe extern "C" fn(Ptr),
}

impl Meta {
    /// Finds a method by exact parameter type names. Returns its code address, or 0.
    unsafe fn find(&self, mut class: Ptr, name: &str, params: &[&str]) -> usize {
        while !class.is_null() {
            let mut iter: Ptr = std::ptr::null_mut();
            loop {
                let m = (self.methods)(class, &mut iter);
                if m.is_null() { break; }
                let n = (self.method_name)(m);
                if n.is_null() || CStr::from_ptr(n).to_bytes() != name.as_bytes() { continue; }
                if (self.param_count)(m) as usize != params.len() { continue; }
                let matches = params.iter().enumerate().all(|(i, wanted)| {
                    let p = (self.type_name)((self.param)(m, i as u32));
                    if p.is_null() { return false; }
                    let same = CStr::from_ptr(p).to_bytes() == wanted.as_bytes();
                    (self.free)(p.cast());
                    same
                });
                // The first field of MethodInfo is the native code address.
                if matches { return *(m as *const usize); }
            }
            class = (self.parent)(class);
        }
        0
    }
}

unsafe fn find_panel(get: GetApi, resolve: unsafe extern "C" fn(*const c_char) -> Ptr) -> Option<()> {
    let h = HOST.get()?;
    let api = |n: &CStr| get(n.as_ptr());
    let raw = |n: &CStr| resolve(n.as_ptr());
    let image: unsafe extern "C" fn(*const c_char) -> *const c_void = sym(api(c"il2cpp_get_assembly_image"))?;
    let nested: unsafe extern "C" fn(Ptr, *const c_char) -> Ptr = sym(api(c"il2cpp_find_nested_class"))?;
    let class_type: unsafe extern "C" fn(Ptr) -> Ptr = sym(raw(c"il2cpp_class_get_type"))?;
    let type_object: unsafe extern "C" fn(Ptr) -> Ptr = sym(raw(c"il2cpp_type_get_object"))?;
    let meta = Meta {
        methods: sym(api(c"il2cpp_class_get_methods"))?,
        parent: sym(raw(c"il2cpp_class_get_parent"))?,
        method_name: sym(raw(c"il2cpp_method_get_name"))?,
        param_count: sym(raw(c"il2cpp_method_get_param_count"))?,
        param: sym(raw(c"il2cpp_method_get_param"))?,
        type_name: sym(raw(c"il2cpp_type_get_name"))?,
        free: sym(raw(c"il2cpp_free"))?,
    };

    let game = image(c"umamusume.dll".as_ptr());
    let core = image(c"UnityEngine.CoreModule.dll".as_ptr());
    if game.is_null() || core.is_null() { problem("game or Unity assembly"); return None; }
    let class = |n: &CStr| (h.get_class)(game, c"Gallop".as_ptr(), n.as_ptr());
    let unity = |n: &CStr| (h.get_class)(core, c"UnityEngine".as_ptr(), n.as_ptr());

    let page = class(c"PartsSingleModeResultFactorListCarouselScrollItem");
    let select = class(c"PartsSingleModeResultFactorSelect");
    let result = class(c"PartsSingleModeResultFactor");
    let text = class(c"TextCommon");
    let object = unity(c"Object");
    let component = unity(c"Component");
    let transform = unity(c"Transform");
    let game_object = unity(c"GameObject");
    let ui_image = image(c"UnityEngine.UI.dll".as_ptr());
    let outline_class = if ui_image.is_null() { std::ptr::null_mut() } else {
        (h.get_class)(ui_image, c"UnityEngine.UI".as_ptr(), c"Outline".as_ptr())
    };
    for (found, name) in [(page, "page class"), (select, "select class"), (result, "result class"),
        (text, "TextCommon"), (object, "Object"), (component, "Component"), (transform, "Transform")]
    {
        if found.is_null() { problem(name); return None; }
    }
    let data = nested(page, c"ScrollItemData".as_ptr());
    if data.is_null() { problem("ScrollItemData"); return None; }
    let field = |k: Ptr, n: &CStr| (h.get_field)(k, n.as_ptr()) as usize;

    let mut instantiate = meta.find(object, "Instantiate",
        &["UnityEngine.Object", "UnityEngine.Transform", "System.Boolean"]);
    let instantiate_takes_bool = instantiate != 0;
    if instantiate == 0 {
        instantiate = meta.find(object, "Instantiate", &["UnityEngine.Object", "UnityEngine.Transform"]);
    }
    let kind = class_type(text);
    let panel = Panel {
        data_field: field(page, c"_scrollItemData"),
        info_field: field(data, c"_factorSelectInfo"),
        model_field: field(select, c"_model"),
        select_root_field: field(select, c"_contentRoot"),
        result_root_field: field(result, c"_contentRoot"),
        instantiate,
        instantiate_takes_bool,
        find: meta.find(transform, "Find", &["System.String"]),
        get_component: meta.find(component, "GetComponent", &["System.Type"]),
        set_name: meta.find(object, "set_name", &["System.String"]),
        text_type: if kind.is_null() { 0 } else { type_object(kind) as usize },
        outline_type: if outline_class.is_null() { 0 } else { type_object(class_type(outline_class)) as usize },
        get_game_object: meta.find(component, "get_gameObject", &[]),
        game_get_component: if game_object.is_null() { 0 } else { meta.find(game_object, "GetComponent", &["System.Type"]) },
        add_component: if game_object.is_null() { 0 } else { meta.find(game_object, "AddComponent", &["System.Type"]) },
        game_object_find: if game_object.is_null() { 0 } else { meta.find(game_object, "Find", &["System.String"]) },
    };
    let mut complete = true;
    for (value, name) in [(panel.data_field, "_scrollItemData"), (panel.info_field, "_factorSelectInfo"),
        (panel.model_field, "_model"), (panel.select_root_field, "select _contentRoot"),
        (panel.result_root_field, "result _contentRoot"), (panel.instantiate, "Instantiate"),
        (panel.find, "Transform.Find"), (panel.get_component, "GetComponent"),
        (panel.set_name, "set_name"), (panel.text_type, "TextCommon type")]
    {
        if value == 0 { problem(name); complete = false; }
    }
    if complete { let _ = PANEL.set(panel); }
    Some(())
}

unsafe fn install(get: GetApi) -> Option<()> {
    let api = |n: &CStr| get(n.as_ptr());
    let resolve: unsafe extern "C" fn(*const c_char) -> Ptr = sym(api(c"il2cpp_resolve_symbol"))?;
    let image: unsafe extern "C" fn(*const c_char) -> *const c_void = sym(api(c"il2cpp_get_assembly_image"))?;
    let nested: unsafe extern "C" fn(Ptr, *const c_char) -> Ptr = sym(api(c"il2cpp_find_nested_class"))?;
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
    if img.is_null() { problem("umamusume.dll"); return None; }
    let class = |n: &CStr| (h.get_class)(img, c"Gallop".as_ptr(), n.as_ptr());
    let method = |k: Ptr, n: &CStr, args: i32| {
        if k.is_null() { std::ptr::null_mut() } else { (h.get_method_addr)(k, n.as_ptr(), args) }
    };
    let row = class(c"PartsFactorListContent");
    let master = class(c"MasterSuccessionFactor");
    if row.is_null() || master.is_null() { problem("factor row or factor data class"); return None; }
    let factor = nested(master, c"SuccessionFactor".as_ptr());
    if factor.is_null() { problem("SuccessionFactor"); return None; }

    let game = Game {
        name: method(factor, c"DefaultNameOrUnique", 0) as usize,
        is_param: method(factor, c"IsParamFactor", 0) as usize,
        is_proper: method(factor, c"IsProperFactor", 0) as usize,
        is_chara: method(factor, c"IsCharaFactor", 0) as usize,
        name_field: (h.get_field)(row, c"_factorName".as_ptr()) as usize,
    };
    if [game.name, game.is_param, game.is_proper, game.is_chara, game.name_field].contains(&0) {
        problem("factor name or type lookup");
        return None;
    }
    let _ = GAME.set(game);

    if find_panel(get, resolve).is_none() { problem("panel setup"); }

    let manager = interceptor(instance());
    let add = |name: &str, target: Ptr, replacement: Ptr, slot: &AtomicPtr<c_void>| {
        let original = if target.is_null() {
            std::ptr::null_mut()
        } else {
            hook(manager, target, replacement)
        };
        if original.is_null() {
            problem(name);
        } else {
            slot.store(original, Ordering::Release);
            HOOKS.fetch_add(1, Ordering::Relaxed);
        }
    };
    let page = class(c"PartsSingleModeResultFactorListCarouselScrollItem");
    let list = class(c"PartsSingleModeResultFactorList");
    let select = class(c"PartsSingleModeResultFactorSelect");
    let result = class(c"PartsSingleModeResultFactor");
    add("SetupForResult", method(row, c"SetupForResult", 4), on_setup as Setup as Ptr, &SETUP);
    add("UpdateFactorList", method(page, c"UpdateFactorList", 0), on_page as Plain as Ptr, &PAGE);
    add("CreateFactorList", method(list, c"CreateFactorList", 0), on_list as Plain as Ptr, &LIST);
    add("OnUpdateIndex", method(select, c"OnUpdateIndex", 2), on_index as Index as Ptr, &INDEX);
    // Temporarily disabled: the crash log stops inside ShowScrollList original.
    // Other hooks remain installed to isolate this one safely.
    add("ShowFactorList", method(result, c"ShowFactorList", 0), on_result_list_shown as Plain as Ptr, &SHOWN);
    add("ShowFactorSelectButton", method(result, c"ShowFactorSelectButton", 0),
        on_result_button_shown as Plain as Ptr, &BUTTON);
    Some(())
}

pub fn seen_factors() -> Vec<String> {
    SEEN.lock().unwrap_or_else(|e| e.into_inner()).iter().cloned().collect()
}

fn recount(tally: &mut Tally, targets: &[Target]) {
    tally.targets = 0;
    tally.white_targets = 0;
    tally.priority_white_targets = 0;
    tally.priority_names.clear();
    tally.normal_names.clear();
    for name in &tally.factor_names {
        if let Some(target) = targets.iter().find(|target| key(&target.name) == key(name)) {
            tally.targets += 1;
            if target.prioritised { tally.priority_names.push(name.clone()); }
            else { tally.normal_names.push(name.clone()); }
        }
    }
    for name in &tally.white_factors {
        if let Some(target) = targets.iter().find(|target| key(&target.name) == key(name)) {
            tally.white_targets += 1;
            if target.prioritised { tally.priority_white_targets += 1; }
        }
    }
}

/// Recalculate every cached tally and refresh the visible panel by looking it
/// up by name. No stale Unity object pointer is retained between screens.
pub fn refresh(targets: &[Target], panel_enabled_now: bool) {
    {
        let mut result = RESULT.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tally) = result.as_mut() { recount(tally, targets); }
    }
    if let Some(pages) = PAGES.get() {
        for tally in pages.lock().unwrap_or_else(|e| e.into_inner()).values_mut() {
            recount(tally, targets);
        }
    }
    let mut active = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(tally) = active.as_mut() { recount(tally, targets); }
    let fallback = RESULT.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let display = active.clone().or(fallback);
    let summary = display.as_ref().map(Tally::summary)
        .unwrap_or_else(|| "No cached factor screen yet. Counts will appear after the next factor list is read.".into());
    *LAST.lock().unwrap_or_else(|e| e.into_inner()) = summary;
    unsafe { refresh_visible_panel(display.as_ref(), panel_enabled_now); }
}

pub fn init(get: GetApi) {
    let p = get(c"hachimi_get_base_dir".as_ptr());
    if !p.is_null() {
        let base_dir: unsafe extern "C" fn() -> *const c_char = unsafe { mem::transmute(p) };
        let dir = unsafe { base_dir() };
        if !dir.is_null() {
            let dir = unsafe { CStr::from_ptr(dir) }.to_string_lossy().into_owned();
            let path = std::path::Path::new(&dir).join("uma_factor_steps.txt");
            if std::fs::metadata(&path).map_or(false, |m| m.len() > 100_000) {
                let _ = std::fs::remove_file(&path);
            }
            let _ = LOG.set(path);
        }
    }
    step("--- game started ---");
    if unsafe { install(get) }.is_none() { problem("detection setup"); }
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
    name.chars().filter(|c| !c.is_whitespace() && !matches!(c, '○' | '◎' | '〇')).map(|c| if c == '〇' { '○' } else { c }).collect::<String>().to_lowercase()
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

    // Checkmark display is independent of factor-count detection. Always
    // track visible labels and determine whether each row is a configured target.
    let priority = {
        let state = lock.lock().unwrap_or_else(|e| e.into_inner());
        let wanted = key(&name);
        state.config.targets.iter().find(|t| key(&t.name) == wanted).map(|t| t.prioritised)
    };

    ROWS.fetch_add(1, Ordering::Relaxed);
    if white && !name.is_empty() {
        SEEN.lock().unwrap_or_else(|e| e.into_inner()).insert(name.clone());
    }
    // Any row's name label can serve as the style template for the panel.
    let label = field(row, g.name_field);
    if !label.is_null() {
        TEMPLATE.store(label, Ordering::Release);
        let class = (h.object_class)(label);
        let get_text = (h.get_method_addr)(class, c"get_text".as_ptr(), 0);
        let set_text = (h.get_method_addr)(class, c"set_text".as_ptr(), 1);
        if !get_text.is_null() && !set_text.is_null() {
            let read: unsafe extern "C" fn(Ptr, Ptr) -> Ptr = mem::transmute(get_text);
            let shown = string(read(label, std::ptr::null_mut()));
            MARKS.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner())
                .entry(label as usize).or_insert_with(|| (label as usize, shown, name.clone()));
        }
    }
    CURRENT.with(|c| {
        let mut t = c.borrow_mut();
        if !name.is_empty() { t.factor_names.push(name.clone()); }
        if white {
            t.white += 1;
            if !name.is_empty() { t.white_factors.push(name.clone()); }
        }
        if let Some(p) = priority {
            t.targets += 1;
            if p { t.priority_names.push(name.clone()); } else { t.normal_names.push(name.clone()); }
            if white {
                t.white_targets += 1;
                if p { t.priority_white_targets += 1; }
            }
        }
    });

    let Some(priority) = priority else { return; };
    if label.is_null() { return; }
    let show_marks = lock.lock().unwrap_or_else(|e| e.into_inner()).config.show_marks;
    let class = (h.object_class)(label);
    let set_text = (h.get_method_addr)(class, c"set_text".as_ptr(), 1);
    let set_rich = (h.get_method_addr)(class, c"set_supportRichText".as_ptr(), 1);
    if set_text.is_null() { return; }
    if !set_rich.is_null() {
        let f: unsafe extern "C" fn(Ptr, bool, Ptr) = mem::transmute(set_rich);
        f(label, true, std::ptr::null_mut());
    }
    let original = MARKS.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner())
        .get(&(label as usize)).map(|entry| entry.1.clone()).unwrap_or_default();
    let colour = match (priority, show_marks) {
        (true, true) => "#FF8C00FF",
        (false, true) => "#1DAA33FF",
        (true, false) => "#FF8C0000",
        (false, false) => "#1DAA3300",
    };
    let value = cstr(&format!("{original} <color={colour}>✔</color>"));
    let managed = (h.string_new)(value.as_ptr());
    if !managed.is_null() {
        let write: unsafe extern "C" fn(Ptr, Ptr, Ptr) = mem::transmute(set_text);
        write(label, managed, std::ptr::null_mut());
    }
}

unsafe extern "C" fn on_setup(this: Ptr, factor: Ptr, info: Ptr, order: Ptr, click: Ptr, method: Ptr) {
    let p = SETUP.load(Ordering::Acquire);
    if p.is_null() { return; }
    let original: Setup = mem::transmute(p);
    step("row: game code");
    original(this, factor, info, order, click, method);
    step("row: checkmark");
    mark(this, factor);
    step("row: done");
}

fn remember(t: Option<&Tally>) {
    if let Some(t) = t {
        *LAST.lock().unwrap_or_else(|e| e.into_inner()) = t.summary();
    }
}

// Rewrites checkmarks on currently visible rows from their saved original labels.
// This is a UI-only operation; it does not attempt to rescan or reload skills.
pub fn apply_marks(targets: &[Target], enabled: bool) {
    let Some(h) = HOST.get() else { return; };
    let marks = MARKS.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    for (text, original, factor_name) in marks.values() {
        if *text == 0 { continue; }
        let priority = targets.iter()
            .find(|target| key(&target.name) == key(factor_name))
            .map(|target| target.prioritised);
        let shown = match priority {
            Some(priority) => {
                // Keep the checkmark in the label and change only its alpha.
                let colour = match (priority, enabled) {
                    (true, true) => "#FF8C00FF",
                    (false, true) => "#1DAA33FF",
                    (true, false) => "#FF8C0000",
                    (false, false) => "#1DAA3300",
                };
                format!("{original} <color={colour}>✔</color>")
            }
            None => original.clone(),
        };
        let value = cstr(&shown);
        let managed = unsafe { (h.string_new)(value.as_ptr()) };
        if !managed.is_null() {
            let object = *text as Ptr;
            let class = unsafe { (h.object_class)(object) };
            let set_text = unsafe { (h.get_method_addr)(class, c"set_text".as_ptr(), 1) };
            if !set_text.is_null() {
                let write: unsafe extern "C" fn(Ptr, Ptr, Ptr) = unsafe { mem::transmute(set_text) };
                unsafe { write(object, managed, std::ptr::null_mut()); }
            }
        }
    }
    drop(marks);
}

unsafe fn collect(original: &AtomicPtr<c_void>, this: Ptr, method: Ptr) -> Option<Tally> {
    let p = original.load(Ordering::Acquire);
    if p.is_null() { return None; }
    let f: Plain = mem::transmute(p);
    // A newly built list replaces the previous screen's row references.
    MARKS.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner()).clear();
    CURRENT.with(|c| *c.borrow_mut() = Tally::default());
    f(this, method);
    Some(CURRENT.with(|c| c.borrow().clone()))
}

/// One page of the reroll selection screen has been built.
unsafe extern "C" fn on_page(this: Ptr, method: Ptr) {
    step("page: game code");
    let Some(tally) = collect(&PAGE, this, method) else { return; };
    step("page: built");
    let Some(g) = PANEL.get() else { return; };
    let info = field(field(this, g.data_field), g.info_field);
    // Always cache the page, even when the optional count panel is hidden.
    // Otherwise target edits have no reroll-page tally to recalculate.
    let pages = PAGES.get_or_init(Default::default);
    pages.lock().unwrap_or_else(|e| e.into_inner()).insert(info as usize, tally.clone());
    *ACTIVE.lock().unwrap_or_else(|e| e.into_inner()) = Some(tally.clone());
    step("page: stored");
    if !panel_enabled() { return; }
}

/// The single result list has been built.
unsafe extern "C" fn on_list(this: Ptr, method: Ptr) {
    step("result list: game code");
    if let Some(tally) = collect(&LIST, this, method) {
        step("result list: built");
        remember(Some(&tally));
        *RESULT.lock().unwrap_or_else(|e| e.into_inner()) = Some(tally.clone());
        *ACTIVE.lock().unwrap_or_else(|e| e.into_inner()) = Some(tally);
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Vec2 { x: f32, y: f32 }

#[repr(C)]
#[derive(Clone, Copy)]
struct Color { r: f32, g: f32, b: f32, a: f32 }

const PANEL_NAME: &CStr = c"UmaFactorPanel";

unsafe fn method(obj: Ptr, name: &CStr, args: i32) -> Ptr {
    let Some(h) = HOST.get() else { return std::ptr::null_mut(); };
    if obj.is_null() { return std::ptr::null_mut(); }
    (h.get_method_addr)((h.object_class)(obj), name.as_ptr(), args)
}

unsafe fn set<T>(obj: Ptr, name: &CStr, value: T) {
    let address = method(obj, name, 1);
    if address.is_null() { return; }
    let f: unsafe extern "C" fn(Ptr, T, Ptr) = mem::transmute_copy(&address);
    f(obj, value, std::ptr::null_mut());
}

unsafe fn get(obj: Ptr, name: &CStr) -> Ptr {
    let address = method(obj, name, 0);
    if address.is_null() { return std::ptr::null_mut(); }
    let f: unsafe extern "C" fn(Ptr, Ptr) -> Ptr = mem::transmute(address);
    f(obj, std::ptr::null_mut())
}

unsafe fn field(obj: Ptr, offset_field: usize) -> Ptr {
    let mut value: Ptr = std::ptr::null_mut();
    if let Some(h) = HOST.get() {
        if !obj.is_null() { (h.field_value)(obj, offset_field as Ptr, (&mut value as *mut Ptr).cast()); }
    }
    value
}

/// Creates or updates our text panel under the given screen component.
unsafe fn show_panel(root: Ptr, tally: Option<&Tally>) {
    let (Some(h), Some(g), Some(lock)) = (HOST.get(), PANEL.get(), STATE.get()) else { return; };
    let parent = get(root, c"get_transform");
    if parent.is_null() { return; }
    let (enabled, bottom) = {
        let state = lock.lock().unwrap_or_else(|e| e.into_inner());
        (state.config.detection_enabled && state.config.show_counts, state.config.panel_bottom)
    };

    step("panel: find existing");
    // Look the panel up each time, so no pointer to a destroyed object is kept.
    let find: unsafe extern "C" fn(Ptr, Ptr, Ptr) -> Ptr = mem::transmute(g.find);
    let child = find(parent, (h.string_new)(PANEL_NAME.as_ptr()), std::ptr::null_mut());
    let mut panel: Ptr = std::ptr::null_mut();
    if !child.is_null() {
        let component: unsafe extern "C" fn(Ptr, Ptr, Ptr) -> Ptr = mem::transmute(g.get_component);
        step("panel: get text component");
        panel = component(child, g.text_type as Ptr, std::ptr::null_mut());
    } else {
        let template = TEMPLATE.load(Ordering::Acquire);
        if template.is_null() || tally.is_none() { return; }
        step(if g.instantiate_takes_bool { "panel: copy label (3)" } else { "panel: copy label (2)" });
        panel = if g.instantiate_takes_bool {
            let f: unsafe extern "C" fn(Ptr, Ptr, bool, Ptr) -> Ptr = mem::transmute(g.instantiate);
            f(template, parent, false, std::ptr::null_mut())
        } else {
            let f: unsafe extern "C" fn(Ptr, Ptr, Ptr) -> Ptr = mem::transmute(g.instantiate);
            f(template, parent, std::ptr::null_mut())
        };
        if panel.is_null() { return; }
        step("panel: rename");
        let rename: unsafe extern "C" fn(Ptr, Ptr, Ptr) = mem::transmute(g.set_name);
        rename(panel, (h.string_new)(PANEL_NAME.as_ptr()), std::ptr::null_mut());
    }
    if panel.is_null() { return; }
    let value = match tally {
        Some(t) if enabled => {
            format!("Total white: {}   Target white: {}   Prioritised target white: {}", t.white, t.white_targets, t.priority_white_targets)
        }
        _ => String::new(),
    };

    step("panel: set_supportRichText");
    set(panel, c"set_supportRichText", true);
    // Compact count-only display; deliberately omit target-name lists.
    set(panel, c"set_fontSize", 24i32);
    // Add Unity's standard UI Outline when the component API is available.
    if g.outline_type != 0 && g.get_game_object != 0 && g.game_get_component != 0 && g.add_component != 0 {
        let get_go: unsafe extern "C" fn(Ptr, Ptr) -> Ptr = mem::transmute(g.get_game_object);
        let go = get_go(panel, std::ptr::null_mut());
        if !go.is_null() {
            let get_component: unsafe extern "C" fn(Ptr, Ptr, Ptr) -> Ptr = mem::transmute(g.game_get_component);
            let add_component: unsafe extern "C" fn(Ptr, Ptr, Ptr) -> Ptr = mem::transmute(g.add_component);
            let mut outline = get_component(go, g.outline_type as Ptr, std::ptr::null_mut());
            if outline.is_null() { outline = add_component(go, g.outline_type as Ptr, std::ptr::null_mut()); }
            if !outline.is_null() {
                set(outline, c"set_effectColor", Color { r: 0.0, g: 0.0, b: 0.0, a: 1.0 });
                set(outline, c"set_effectDistance", Vec2 { x: 1.2, y: -1.2 });
            }
        }
    }
    step("panel: set_raycastTarget");
    set(panel, c"set_raycastTarget", false);
    step("panel: set_resizeTextForBestFit");
    set(panel, c"set_resizeTextForBestFit", false);
    step("panel: set_horizontalOverflow");
    set(panel, c"set_horizontalOverflow", 0i32); // wrap
    step("panel: set_verticalOverflow");
    set(panel, c"set_verticalOverflow", 1i32); // overflow
    step("panel: set_alignment");
    set(panel, c"set_alignment", if bottom { 7i32 } else { 1i32 });
    step("panel: set_text");
    set(panel, c"set_text", (h.string_new)(cstr(&value).as_ptr()));

    let rect = get(panel, c"get_transform");
    let y = if bottom { 0.0 } else { 1.0 };
    step("panel: set_anchorMin");
    set(rect, c"set_anchorMin", Vec2 { x: 0.5, y });
    step("panel: set_anchorMax");
    set(rect, c"set_anchorMax", Vec2 { x: 0.5, y });
    step("panel: set_pivot");
    set(rect, c"set_pivot", Vec2 { x: 0.5, y });
    step("panel: set_sizeDelta");
    set(rect, c"set_sizeDelta", Vec2 { x: 1040.0, y: 88.0 });
    step("panel: set_anchoredPosition");
    set(rect, c"set_anchoredPosition", Vec2 { x: 0.0, y: if bottom { 350.0 } else { -50.0 } });
    step("panel: done");
}

/// Show or hide the existing count panel without changing detection state.
pub fn set_panel_visibility(visible: bool) {
    let (Some(h), Some(g)) = (HOST.get(), PANEL.get()) else { return; };
    if g.game_object_find == 0 || g.game_get_component == 0 { return; }
    unsafe {
        // Disable only the Text component, not its GameObject. This keeps the
        // object discoverable while hidden, so it can always be shown again.
        let find: unsafe extern "C" fn(Ptr, Ptr) -> Ptr = mem::transmute(g.game_object_find);
        let object = find((h.string_new)(PANEL_NAME.as_ptr()), std::ptr::null_mut());
        if object.is_null() { return; }
        let get_component: unsafe extern "C" fn(Ptr, Ptr, Ptr) -> Ptr = mem::transmute(g.game_get_component);
        let panel = get_component(object, g.text_type as Ptr, std::ptr::null_mut());
        if panel.is_null() { return; }
        let class = (h.object_class)(panel);
        let set_enabled = (h.get_method_addr)(class, c"set_enabled".as_ptr(), 1);
        if !set_enabled.is_null() {
            let call: unsafe extern "C" fn(Ptr, bool, Ptr) = mem::transmute(set_enabled);
            call(panel, visible, std::ptr::null_mut());
        }
    }
}

/// Move an existing count panel immediately; the next screen build uses the same setting.
pub fn set_panel_position(bottom: bool) {
    let (Some(h), Some(g)) = (HOST.get(), PANEL.get()) else { return; };
    if g.game_object_find == 0 || g.game_get_component == 0 { return; }
    unsafe {
        // The panel GameObject stays active even when its Text component is hidden.
        let find: unsafe extern "C" fn(Ptr, Ptr) -> Ptr = mem::transmute(g.game_object_find);
        let object = find((h.string_new)(PANEL_NAME.as_ptr()), std::ptr::null_mut());
        if object.is_null() { return; }
        let get_component: unsafe extern "C" fn(Ptr, Ptr, Ptr) -> Ptr = mem::transmute(g.game_get_component);
        let panel = get_component(object, g.text_type as Ptr, std::ptr::null_mut());
        if panel.is_null() { return; }
        let rect = get(panel, c"get_transform");
        let y = if bottom { 0.0 } else { 1.0 };
        set(rect, c"set_anchorMin", Vec2 { x: 0.5, y });
        set(rect, c"set_anchorMax", Vec2 { x: 0.5, y });
        set(rect, c"set_pivot", Vec2 { x: 0.5, y });
        set(rect, c"set_anchoredPosition", Vec2 { x: 0.0, y: if bottom { 350.0 } else { -50.0 } });
    }
}

/// Refresh only an existing panel. GameObject.Find avoids retaining a Unity
/// pointer after the screen is destroyed or replaced.
unsafe fn refresh_visible_panel(tally: Option<&Tally>, enabled: bool) {
    let (Some(h), Some(g)) = (HOST.get(), PANEL.get()) else { return; };
    if g.game_object_find == 0 || g.game_get_component == 0 { return; }
    let find: unsafe extern "C" fn(Ptr, Ptr) -> Ptr = mem::transmute(g.game_object_find);
    let game_object = find((h.string_new)(PANEL_NAME.as_ptr()), std::ptr::null_mut());
    if game_object.is_null() { return; }
    let get_component: unsafe extern "C" fn(Ptr, Ptr, Ptr) -> Ptr = mem::transmute(g.game_get_component);
    let panel = get_component(game_object, g.text_type as Ptr, std::ptr::null_mut());
    if panel.is_null() { return; }
    let value = match tally {
        Some(t) if enabled => format!("Total white: {}   Target white: {}   Prioritised target white: {}", t.white, t.white_targets, t.priority_white_targets),
        _ => String::new(),
    };
    set(panel, c"set_supportRichText", true);
    set(panel, c"set_fontSize", 24i32);
    let rect = get(panel, c"get_transform");
    set(rect, c"set_sizeDelta", Vec2 { x: 1040.0, y: 88.0 });
    set(panel, c"set_text", (h.string_new)(cstr(&value).as_ptr()));
}

fn page_tally(info: Ptr) -> Option<Tally> {
    PAGES.get().and_then(|m| {
        m.lock().unwrap_or_else(|e| e.into_inner()).get(&(info as usize)).cloned()
    })
}

/// The player moved to another reroll page.
unsafe extern "C" fn on_index(this: Ptr, index: i32, data: Ptr, method: Ptr) {
    let p = INDEX.load(Ordering::Acquire);
    if p.is_null() { return; }
    let original: Index = mem::transmute(p);
    step("page change: game code");
    original(this, index, data, method);
    step("page change: done");
    if !panel_enabled() { return; }
    let Some(g) = PANEL.get() else { return; };
    let tally = page_tally(field(data, g.info_field));
    *ACTIVE.lock().unwrap_or_else(|e| e.into_inner()) = tally.clone();
    remember(tally.as_ref());
    show_panel(field(this, g.select_root_field), tally.as_ref());
}

unsafe fn result_shown(slot: &AtomicPtr<c_void>, this: Ptr, method: Ptr) {
    let p = slot.load(Ordering::Acquire);
    if p.is_null() { return; }
    let original: Plain = mem::transmute(p);
    step("result shown: game code");
    original(this, method);
    step("result shown: done");
    if !panel_enabled() { return; }
    let Some(g) = PANEL.get() else { return; };
    let tally = RESULT.lock().unwrap_or_else(|e| e.into_inner()).clone();
    *ACTIVE.lock().unwrap_or_else(|e| e.into_inner()) = tally.clone();
    remember(tally.as_ref());
    show_panel(field(this, g.result_root_field), tally.as_ref());
}

unsafe extern "C" fn on_result_list_shown(this: Ptr, method: Ptr) { result_shown(&SHOWN, this, method); }
unsafe extern "C" fn on_result_button_shown(this: Ptr, method: Ptr) { result_shown(&BUTTON, this, method); }

/// Detection results and one-tap target adding, drawn inside the tracker window.
pub unsafe fn draw(ui: Ptr, state: &mut State) {
    let Some(api) = API.get() else { return; };
    (api.heading)(ui, c"Results".as_ptr());
    let info = cstr(&format!("Hooks installed: {}/6, factor rows read: {}",
        HOOKS.load(Ordering::Relaxed), ROWS.load(Ordering::Relaxed)));
    (api.label)(ui, info.as_ptr());
    let last = cstr(&LAST.lock().unwrap_or_else(|e| e.into_inner()));
    (api.label)(ui, last.as_ptr());
    let problems = PROBLEMS.lock().unwrap_or_else(|e| e.into_inner()).join(", ");
    if !problems.is_empty() {
        let text = cstr(&format!("Not found: {problems}"));
        (api.label)(ui, text.as_ptr());
    }

    if (api.checkbox)(ui, c"Show checkmarks".as_ptr(), &mut state.config.show_marks) {
        save_default(&state.config);
        apply_marks(&state.config.targets, state.config.show_marks);
    }
    if (api.checkbox)(ui, c"Show white count panel".as_ptr(), &mut state.config.show_counts) {
        save_default(&state.config);
        set_panel_visibility(state.config.show_counts);
    }
    let position_label = cstr(if state.config.panel_bottom {
        "Panel position: Bottom (switch to Top)"
    } else {
        "Panel position: Top (switch to Bottom)"
    });
    if (api.button)(ui, position_label.as_ptr())
        && state.last_position_toggle.elapsed() >= std::time::Duration::from_secs(1)
    {
        state.config.panel_bottom = !state.config.panel_bottom;
        state.last_position_toggle = std::time::Instant::now();
        save_default(&state.config);
        set_panel_position(state.config.panel_bottom);
    }

    if let Some(path) = LOG.get() {
        let text = cstr(&format!("Step log: {}", path.display()));
        (api.label)(ui, text.as_ptr());
    }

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
            refresh(&state.config.targets, state.config.detection_enabled && state.config.show_counts);
        }
    }
}
