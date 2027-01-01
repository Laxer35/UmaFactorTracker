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
    info_field: usize,
    model_field: usize,
    select_root_field: usize,
    result_root_field: usize,
    instantiate: usize,
    find: usize,
    get_component: usize,
}

#[derive(Default, Clone)]
struct Tally {
    targets: u32,
    white: u32,
    white_targets: u32,
    priority_names: Vec<String>,
    normal_names: Vec<String>,
}

impl Tally {
    fn summary(&self) -> String {
        format!("Targets {} (priority {}) / White {}, targeted {}",
            self.targets, self.priority_names.len(), self.white, self.white_targets)
    }
}

static HOST: OnceLock<Host> = OnceLock::new();
static GAME: OnceLock<Game> = OnceLock::new();
static SETUP: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static PAGE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static LIST: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static INDEX: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static SELECT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static SHOWN: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static BUTTON: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static TEMPLATE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static RESULT: Mutex<Option<Tally>> = Mutex::new(None);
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
    let result = class(c"PartsSingleModeResultFactor");
    let data_class = find_nested(page, c"ScrollItemData".as_ptr());
    let core = image(c"UnityEngine.CoreModule.dll".as_ptr());
    if result.is_null() || data_class.is_null() || core.is_null() { return None; }
    let unity = |n: &CStr| (h.get_class)(core, c"UnityEngine".as_ptr(), n.as_ptr());
    let object = unity(c"Object");
    let component = unity(c"Component");
    let transform = unity(c"Transform");
    if object.is_null() || component.is_null() || transform.is_null() { return None; }
    let overload: unsafe extern "C" fn(Ptr, *const c_char, *const u32, usize) -> Ptr =
        sym(api(c"il2cpp_get_method_overload_addr"))?;
    // Type codes: 0x12 class, 0x02 bool, 0x0e string.
    let instantiate_args = [0x12u32, 0x12, 0x02];
    let string_args = [0x0eu32];
    let field_of = |k: Ptr, n: &CStr| (h.get_field)(k, n.as_ptr()) as usize;
    let game = Game {
        name: method(factor, c"DefaultNameOrUnique", 0) as usize,
        is_param: method(factor, c"IsParamFactor", 0) as usize,
        is_proper: method(factor, c"IsProperFactor", 0) as usize,
        is_chara: method(factor, c"IsCharaFactor", 0) as usize,
        name_field: (h.get_field)(row, c"_factorName".as_ptr()) as usize,
        data_field: field_of(page, c"_scrollItemData"),
        info_field: field_of(data_class, c"_factorSelectInfo"),
        model_field: field_of(select, c"_model"),
        select_root_field: field_of(select, c"_contentRoot"),
        result_root_field: field_of(result, c"_contentRoot"),
        instantiate: overload(object, c"Instantiate".as_ptr(), instantiate_args.as_ptr(), 3) as usize,
        find: overload(transform, c"Find".as_ptr(), string_args.as_ptr(), 1) as usize,
        get_component: overload(component, c"GetComponent".as_ptr(), string_args.as_ptr(), 1) as usize,
    };
    if [game.name, game.is_param, game.is_proper, game.is_chara, game.name_field, game.data_field,
        game.info_field, game.model_field, game.select_root_field, game.result_root_field,
        game.instantiate, game.find, game.get_component].contains(&0)
    {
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
    add(method(select, c"ShowScrollList", 0), on_select_shown as Plain as Ptr, &SELECT);
    add(method(result, c"ShowFactorList", 0), on_result_list_shown as Plain as Ptr, &SHOWN);
    add(method(result, c"ShowFactorSelectButton", 0), on_result_button_shown as Plain as Ptr, &BUTTON);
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
        SEEN.lock().unwrap_or_else(|e| e.into_inner()).insert(name.clone());
    }
    // Any row's name label can serve as the style template for the panel.
    let label = field(row, g.name_field);
    if !label.is_null() { TEMPLATE.store(label, Ordering::Release); }
    CURRENT.with(|c| {
        let mut t = c.borrow_mut();
        if white { t.white += 1; }
        if let Some(p) = priority {
            t.targets += 1;
            if p { t.priority_names.push(name.clone()); } else { t.normal_names.push(name.clone()); }
            if white { t.white_targets += 1; }
        }
    });

    let Some(priority) = priority else { return; };
    if !lock.lock().unwrap_or_else(|e| e.into_inner()).config.show_marks { return; }
    let text = label;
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

fn remember(t: Option<&Tally>) {
    if let Some(t) = t {
        *LAST.lock().unwrap_or_else(|e| e.into_inner()) = t.summary();
    }
}

unsafe fn collect(original: &AtomicPtr<c_void>, this: Ptr, method: Ptr) -> Option<Tally> {
    let p = original.load(Ordering::Acquire);
    if p.is_null() { return None; }
    let f: Plain = mem::transmute(p);
    CURRENT.with(|c| *c.borrow_mut() = Tally::default());
    f(this, method);
    Some(CURRENT.with(|c| c.borrow().clone()))
}

/// One page of the reroll selection screen has been built.
unsafe extern "C" fn on_page(this: Ptr, method: Ptr) {
    let Some(tally) = collect(&PAGE, this, method) else { return; };
    let Some(g) = GAME.get() else { return; };
    let info = field(field(this, g.data_field), g.info_field);
    let pages = PAGES.get_or_init(Default::default);
    pages.lock().unwrap_or_else(|e| e.into_inner()).insert(info as usize, tally);
}

/// The single result list has been built.
unsafe extern "C" fn on_list(this: Ptr, method: Ptr) {
    if let Some(tally) = collect(&LIST, this, method) {
        remember(Some(&tally));
        *RESULT.lock().unwrap_or_else(|e| e.into_inner()) = Some(tally);
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Vec2 { x: f32, y: f32 }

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
    let (Some(h), Some(g), Some(lock)) = (HOST.get(), GAME.get(), STATE.get()) else { return; };
    let parent = get(root, c"get_transform");
    if parent.is_null() { return; }
    let (enabled, bottom) = {
        let state = lock.lock().unwrap_or_else(|e| e.into_inner());
        (state.config.detection_enabled && state.config.show_counts, state.config.panel_bottom)
    };

    // Look the panel up each time, so no pointer to a destroyed object is kept.
    let find: unsafe extern "C" fn(Ptr, Ptr, Ptr) -> Ptr = mem::transmute(g.find);
    let child = find(parent, (h.string_new)(PANEL_NAME.as_ptr()), std::ptr::null_mut());
    let mut panel: Ptr = std::ptr::null_mut();
    if !child.is_null() {
        let component: unsafe extern "C" fn(Ptr, Ptr, Ptr) -> Ptr = mem::transmute(g.get_component);
        panel = component(child, (h.string_new)(c"TextCommon".as_ptr()), std::ptr::null_mut());
    } else {
        let template = TEMPLATE.load(Ordering::Acquire);
        if template.is_null() || tally.is_none() { return; }
        let instantiate: unsafe extern "C" fn(Ptr, Ptr, bool, Ptr) -> Ptr = mem::transmute(g.instantiate);
        panel = instantiate(template, parent, false, std::ptr::null_mut());
        set(panel, c"set_name", (h.string_new)(PANEL_NAME.as_ptr()));
    }
    if panel.is_null() { return; }

    let value = match tally {
        Some(t) if enabled => {
            let mut text = format!("White: {}   Targeted white: {}   All targets: {}",
                t.white, t.white_targets, t.targets);
            let names = |v: &[String]| if v.is_empty() { "-".to_string() } else { v.join("、") };
            text.push_str(&format!("\n<color=#FF8C00>Priority: {}</color>", names(&t.priority_names)));
            text.push_str(&format!("\n<color=#1DAA33>Normal: {}</color>", names(&t.normal_names)));
            text
        }
        _ => String::new(),
    };

    set(panel, c"set_supportRichText", true);
    set(panel, c"set_raycastTarget", false);
    set(panel, c"set_resizeTextForBestFit", false);
    set(panel, c"set_horizontalOverflow", 0i32); // wrap
    set(panel, c"set_verticalOverflow", 1i32); // overflow
    set(panel, c"set_alignment", if bottom { 7i32 } else { 1i32 });
    set(panel, c"set_text", (h.string_new)(cstr(&value).as_ptr()));

    let rect = get(panel, c"get_transform");
    let y = if bottom { 0.0 } else { 1.0 };
    set(rect, c"set_anchorMin", Vec2 { x: 0.5, y });
    set(rect, c"set_anchorMax", Vec2 { x: 0.5, y });
    set(rect, c"set_pivot", Vec2 { x: 0.5, y });
    set(rect, c"set_sizeDelta", Vec2 { x: 1000.0, y: 200.0 });
    set(rect, c"set_anchoredPosition", Vec2 { x: 0.0, y: if bottom { 320.0 } else { -40.0 } });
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
    original(this, index, data, method);
    let Some(g) = GAME.get() else { return; };
    let tally = page_tally(field(data, g.info_field));
    remember(tally.as_ref());
    show_panel(field(this, g.select_root_field), tally.as_ref());
}

/// The reroll screen has just shown its first list.
unsafe extern "C" fn on_select_shown(this: Ptr, method: Ptr) {
    let p = SELECT.load(Ordering::Acquire);
    if p.is_null() { return; }
    let original: Plain = mem::transmute(p);
    original(this, method);
    let Some(g) = GAME.get() else { return; };
    let model = field(this, g.model_field);
    let tally = page_tally(get(model, c"get_CurrentFactorSelectInfo"));
    remember(tally.as_ref());
    show_panel(field(this, g.select_root_field), tally.as_ref());
}

unsafe fn result_shown(slot: &AtomicPtr<c_void>, this: Ptr, method: Ptr) {
    let p = slot.load(Ordering::Acquire);
    if p.is_null() { return; }
    let original: Plain = mem::transmute(p);
    original(this, method);
    let Some(g) = GAME.get() else { return; };
    let tally = RESULT.lock().unwrap_or_else(|e| e.into_inner()).clone();
    show_panel(field(this, g.result_root_field), tally.as_ref());
}

unsafe extern "C" fn on_result_list_shown(this: Ptr, method: Ptr) { result_shown(&SHOWN, this, method); }
unsafe extern "C" fn on_result_button_shown(this: Ptr, method: Ptr) { result_shown(&BUTTON, this, method); }

/// Detection results and one-tap target adding, drawn inside the tracker window.
pub unsafe fn draw(ui: Ptr, state: &mut State) {
    let Some(api) = API.get() else { return; };
    (api.heading)(ui, c"Results".as_ptr());
    let info = cstr(&format!("Hooks installed: {}/7, factor rows read: {}",
        HOOKS.load(Ordering::Relaxed), ROWS.load(Ordering::Relaxed)));
    (api.label)(ui, info.as_ptr());
    let last = cstr(&LAST.lock().unwrap_or_else(|e| e.into_inner()));
    (api.label)(ui, last.as_ptr());

    if (api.checkbox)(ui, c"Show checkmarks".as_ptr(), &mut state.config.show_marks) {
        save_default(&state.config);
    }
    if (api.checkbox)(ui, c"Show white count panel".as_ptr(), &mut state.config.show_counts) {
        save_default(&state.config);
    }
    if (api.checkbox)(ui, c"Show panel at the bottom".as_ptr(), &mut state.config.panel_bottom) {
        save_default(&state.config);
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
        }
    }
}
