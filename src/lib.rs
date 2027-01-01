//! Uma Factor Tracker — Hachimi Edge Plugin API v3.
//! Settings UI and named target-list persistence. Factor scanning is not
//! enabled until the JP IL2CPP screen/data model has been verified.

mod catalog;
mod discovery;
mod scan;

use std::{
    ffi::{c_char, c_void, CStr, CString},
    fs, mem,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};
use serde::{Deserialize, Serialize};

#[repr(i32)]
pub enum InitResult { Error = 0, Ok = 1 }

type GetApi = extern "C" fn(*const c_char) -> *mut c_void;
type MenuCallback = extern "C" fn(*mut c_void);
type WindowCallback = extern "C" fn(*mut c_void, *mut c_void);

#[derive(Clone, Serialize, Deserialize)]
struct Target { name: String, prioritised: bool }

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
struct Config { detection_enabled: bool, targets: Vec<Target>, panel_bottom: bool, show_marks: bool, #[serde(rename = "panel_enabled_v2")] show_counts: bool }

impl Default for Config {
    fn default() -> Self { Self { detection_enabled: false, targets: Vec::new(), panel_bottom: false, show_marks: true, show_counts: false } }
}

struct State {
    config: Config,
    add_buf: [c_char; 128],
    profile_buf: [c_char; 64],
    factor_search_buf: [c_char; 128],
    factor_index: i32,
    target_type_index: i32,
    factor_page: usize,
    status: String,
}

impl Default for State {
    fn default() -> Self {
        let mut s = Self {
            config: Config::default(),
            add_buf: [0; 128],
            profile_buf: [0; 64],
            factor_search_buf: [0; 128],
            factor_index: 0,
            target_type_index: 0,
            factor_page: 0,
            status: "Ready.".into(),
        };
        put_text(&mut s.profile_buf, "default");
        s
    }
}

struct Api {
    log: unsafe extern "C" fn(i32, *const c_char, *const c_char),
    register_menu: unsafe extern "C" fn(*const c_char, Option<MenuCallback>, *mut c_void) -> bool,
    notify: unsafe extern "C" fn(*const c_char) -> bool,
    new_window_id: unsafe extern "C" fn() -> i32,
    show_window: unsafe extern "C" fn(i32, *const c_char, Option<WindowCallback>, Option<WindowCallback>, *mut c_void) -> bool,
    heading: unsafe extern "C" fn(*mut c_void, *const c_char) -> bool,
    label: unsafe extern "C" fn(*mut c_void, *const c_char) -> bool,
    separator: unsafe extern "C" fn(*mut c_void) -> bool,
    button: unsafe extern "C" fn(*mut c_void, *const c_char) -> bool,
    small_button: unsafe extern "C" fn(*mut c_void, *const c_char) -> bool,
    checkbox: unsafe extern "C" fn(*mut c_void, *const c_char, *mut bool) -> bool,
    text_edit: unsafe extern "C" fn(*mut c_void, *mut c_char, usize) -> bool,
    combo_menu: Option<unsafe extern "C" fn(*mut c_void, *const c_char, *mut i32, *const *const c_char, usize, *mut c_char, usize) -> bool>,
    get_base_dir: unsafe extern "C" fn() -> *const c_char,
}

static API: OnceLock<Api> = OnceLock::new();
static STATE: OnceLock<Mutex<State>> = OnceLock::new();
static WIN_ID: OnceLock<i32> = OnceLock::new();
static PROFILE_DIR: OnceLock<PathBuf> = OnceLock::new();

unsafe fn lookup<T: Copy>(get: GetApi, name: &CStr) -> Option<T> {
    let p = get(name.as_ptr());
    if p.is_null() { None } else { Some(mem::transmute_copy(&p)) }
}

fn cstr(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap_or_else(|_| CString::new("text").unwrap())
}
fn read_text(buf: &[c_char]) -> String {
    unsafe { CStr::from_ptr(buf.as_ptr()) }.to_string_lossy().trim().to_string()
}
fn put_text(buf: &mut [c_char], s: &str) {
    buf.fill(0);
    let b = s.as_bytes();
    let n = b.len().min(buf.len().saturating_sub(1));
    for i in 0..n { buf[i] = b[i] as c_char; }
}
fn path_for(name: &str) -> Option<PathBuf> {
    let safe: String = name.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(40).collect();
    if safe.is_empty() { return None; }
    Some(PROFILE_DIR.get()?.join(format!("{safe}.json")))
}
fn save_named(name: &str, cfg: &Config) -> bool {
    let Some(path) = path_for(name) else { return false; };
    if fs::create_dir_all(path.parent().unwrap_or(Path::new("."))).is_err() { return false; }
    match serde_json::to_vec_pretty(cfg) {
        Ok(bytes) => fs::write(path, bytes).is_ok(),
        Err(_) => false,
    }
}
fn load_named(name: &str) -> Option<Config> {
    let bytes = fs::read(path_for(name)?).ok()?;
    serde_json::from_slice(&bytes).ok()
}
fn save_default(cfg: &Config) {
    let _ = save_named("default", cfg);
}

extern "C" fn open_tracker(_: *mut c_void) {
    let (Some(api), Some(id)) = (API.get(), WIN_ID.get()) else { return; };
    let ok = unsafe {
        (api.show_window)(*id, c"Uma Factor Tracker".as_ptr(), Some(draw_window), None, std::ptr::null_mut())
    };
    if !ok { unsafe { (api.notify)(c"Unable to open tracker settings".as_ptr()); } }
}

extern "C" fn draw_window(ui: *mut c_void, _: *mut c_void) {
    let (Some(api), Some(lock)) = (API.get(), STATE.get()) else { return; };
    let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        (api.heading)(ui, c"Detection".as_ptr());
        if (api.button)(ui, c"Update tracker".as_ptr()) {
            let catalog_result = catalog::reload();
            scan::refresh(&state.config.targets, state.config.detection_enabled && state.config.show_counts);
            state.status = match catalog_result {
                Ok(count) => format!("Tracker updated. Re-read {count} skill names; cached counts retained and recalculated. Panel text refreshes on the next factor-screen update."),
                Err(error) => format!("Tracker updated; cached counts retained. Skill catalogue: {error}"),
            };
        }
        if (api.checkbox)(ui, c"Enable factor detection".as_ptr(), &mut state.config.detection_enabled) {
            state.status = if state.config.detection_enabled {
                "Detection enabled.".into()
            } else { "Detection disabled.".into() };
            save_default(&state.config);
        }
        (api.separator)(ui);

        (api.heading)(ui, c"Developer".as_ptr());
        if (api.button)(ui, c"Dump factor classes".as_ptr()) {
            discovery::start();
        }
        let dump_status = cstr(&discovery::status());
        (api.label)(ui, dump_status.as_ptr());
        (api.separator)(ui);

        (api.heading)(ui, c"Target skills".as_ptr());
        (api.label)(ui, c"Search the skill catalogue:".as_ptr());
        if (api.text_edit)(ui, state.factor_search_buf.as_mut_ptr(), state.factor_search_buf.len()) {
            state.factor_page = 0;
            state.factor_index = 0;
        }
        let query = read_text(&state.factor_search_buf).to_lowercase();
        let catalog = catalog::names();
        let source = if catalog.is_empty() { scan::seen_factors() } else { catalog };
        let filtered: Vec<String> = source.into_iter()
            .filter(|name| query.is_empty() || name.to_lowercase().contains(&query))
            .collect();
        const PAGE_SIZE: usize = 50;
        let page_count = (filtered.len() + PAGE_SIZE - 1) / PAGE_SIZE;
        if page_count == 0 {
            state.factor_page = 0;
            state.factor_index = 0;
            (api.label)(ui, c"No matching skill names found. Check the Hachimi translation catalogue.".as_ptr());
        } else {
            if state.factor_page >= page_count { state.factor_page = page_count - 1; }
            let begin = state.factor_page * PAGE_SIZE;
            let finish = (begin + PAGE_SIZE).min(filtered.len());
            let page_items = &filtered[begin..finish];
            if state.factor_index < 0 || state.factor_index as usize >= page_items.len() { state.factor_index = 0; }
            let labels: Vec<CString> = page_items.iter().map(|s| cstr(s)).collect();
            let pointers: Vec<*const c_char> = labels.iter().map(|s| s.as_ptr()).collect();
            if let Some(combo) = api.combo_menu {
                combo(ui, c"factor_target_picker".as_ptr(), &mut state.factor_index,
                    pointers.as_ptr(), pointers.len(), std::ptr::null_mut(), 0);
                let types = [c"Normal target".as_ptr(), c"Prioritised target".as_ptr()];
                combo(ui, c"factor_target_type".as_ptr(), &mut state.target_type_index,
                    types.as_ptr(), types.len(), std::ptr::null_mut(), 0);
                let page_label = cstr(&format!("Page {} / {} — showing {}–{} of {}", state.factor_page + 1, page_count, begin + 1, finish, filtered.len()));
                (api.label)(ui, page_label.as_ptr());
                if (api.small_button)(ui, c"Previous page".as_ptr()) && state.factor_page > 0 {
                    state.factor_page -= 1;
                    state.factor_index = 0;
                }
                if (api.small_button)(ui, c"Next page".as_ptr()) && state.factor_page + 1 < page_count {
                    state.factor_page += 1;
                    state.factor_index = 0;
                }
                if (api.button)(ui, c"Add selected factor".as_ptr()) {
                    if let Some(name) = page_items.get(state.factor_index.max(0) as usize) {
                        if !state.config.targets.iter().any(|t| t.name.eq_ignore_ascii_case(name)) {
                            let prioritised = state.target_type_index == 1;
                            state.config.targets.push(Target { name: name.to_string(), prioritised });
                            state.status = format!("Added '{name}'.");
                            save_default(&state.config);
                            scan::refresh(&state.config.targets, state.config.detection_enabled && state.config.show_counts);
                        } else { state.status = "That factor is already a target.".into(); }
                    }
                }
            } else {
                (api.label)(ui, c"Searchable dropdown requires a newer Hachimi Edge API.".as_ptr());
            }
        }
        let catalogue_status = cstr(&catalog::status());
        (api.label)(ui, catalogue_status.as_ptr());

        // Manual entry does not depend on the catalogue.
        (api.separator)(ui);
        (api.heading)(ui, c"Add skill manually".as_ptr());
        (api.label)(ui, c"Enter the exact in-game skill name (Japanese is recommended):".as_ptr());
        (api.text_edit)(ui, state.add_buf.as_mut_ptr(), state.add_buf.len());
        let manual_types = [c"Normal target".as_ptr(), c"Prioritised target".as_ptr()];
        if let Some(combo) = api.combo_menu {
            combo(ui, c"manual_skill_target_type".as_ptr(), &mut state.target_type_index,
                manual_types.as_ptr(), manual_types.len(), std::ptr::null_mut(), 0);
        }
        if (api.button)(ui, c"Add manual skill".as_ptr()) {
            let name = read_text(&state.add_buf);
            if name.is_empty() {
                state.status = "Enter a skill name first.".into();
            } else if state.config.targets.iter().any(|t| t.name.eq_ignore_ascii_case(&name)) {
                state.status = "That skill is already in the target list.".into();
            } else {
                let prioritised = state.target_type_index == 1;
                state.config.targets.push(Target { name: name.clone(), prioritised });
                state.add_buf.fill(0);
                save_default(&state.config);
                scan::refresh(&state.config.targets, state.config.detection_enabled && state.config.show_counts);
                state.status = format!("Added manual skill '{name}'.");
            }
        }

        (api.separator)(ui);
        (api.label)(ui, c"Target list — prioritised entries are marked [P].".as_ptr());
        let mut remove: Option<usize> = None;
        let mut priority_changed = false;
        let count = state.config.targets.len();
        for i in 0..count {
            let label = cstr(&format!("{} {}", if state.config.targets[i].prioritised { "[P]" } else { "[ ]" }, state.config.targets[i].name));
            (api.label)(ui, label.as_ptr());
            let checkbox_label = cstr(&format!("Prioritise##target_{i}"));
            if (api.checkbox)(ui, checkbox_label.as_ptr(), &mut state.config.targets[i].prioritised) {
                priority_changed = true;
            }
            let remove_label = cstr(&format!("Remove##target_{i}"));
            if (api.small_button)(ui, remove_label.as_ptr()) { remove = Some(i); }
        }
        if priority_changed {
            state.status = "Priority changed.".into();
            save_default(&state.config);
            scan::refresh(&state.config.targets, state.config.detection_enabled && state.config.show_counts);
        }
        if let Some(i) = remove {
            state.config.targets.remove(i);
            state.status = "Target removed.".into();
            save_default(&state.config);
            scan::refresh(&state.config.targets, state.config.detection_enabled && state.config.show_counts);
        }
        (api.separator)(ui);

        (api.heading)(ui, c"Save / Load target lists".as_ptr());
        (api.label)(ui, c"List name (letters, numbers, _ and -):".as_ptr());
        (api.text_edit)(ui, state.profile_buf.as_mut_ptr(), state.profile_buf.len());
        if (api.button)(ui, c"Save target list".as_ptr()) {
            let name = read_text(&state.profile_buf);
            let saved = save_named(&name, &state.config);
            if saved {
                save_default(&state.config);
                state.status = format!("Saved '{name}'. It will also auto-load next launch.");
            } else { state.status = "Save failed. Check the name and Hachimi folder permissions.".into(); }
        }
        if (api.button)(ui, c"Load target list".as_ptr()) {
            let name = read_text(&state.profile_buf);
            if let Some(cfg) = load_named(&name) {
                // A target list replaces targets only, not the display settings.
                state.config.targets = cfg.targets;
                save_default(&state.config);
                scan::refresh(&state.config.targets, state.config.detection_enabled && state.config.show_counts);
                state.status = format!("Loaded '{name}'.");
            } else { state.status = "Could not load that list. Save it first or check its name.".into(); }
        }
        (api.separator)(ui);
        let status = cstr(&state.status);
        (api.label)(ui, status.as_ptr());
        (api.separator)(ui);
        scan::draw(ui, &mut state);
    }
}

#[no_mangle]
pub extern "C" fn hachimi_init_v3(get: GetApi, version: i32) -> InitResult {
    if version < 3 { return InitResult::Error; }
    let api = unsafe {
        macro_rules! req { ($n:literal) => { match lookup(get, cstr($n).as_c_str()) { Some(v) => v, None => return InitResult::Error } }; }
        Api {
            log: req!("log"),
            register_menu: req!("gui_register_menu_item"),
            notify: req!("gui_show_notification"),
            new_window_id: req!("gui_new_window_id"),
            show_window: req!("gui_show_window"),
            heading: req!("gui_ui_heading"),
            label: req!("gui_ui_label"),
            separator: req!("gui_ui_separator"),
            button: req!("gui_ui_button"),
            small_button: req!("gui_ui_small_button"),
            checkbox: req!("gui_ui_checkbox"),
            text_edit: req!("gui_ui_text_edit_singleline"),
            combo_menu: lookup(get, c"gui_ui_combo_menu"),
            get_base_dir: req!("hachimi_get_base_dir"),
        }
    };
    if API.set(api).is_err() { return InitResult::Error; }
    let api = API.get().unwrap();

    let base = unsafe { (api.get_base_dir)() };
    if !base.is_null() {
        let root = unsafe { CStr::from_ptr(base) }.to_string_lossy();
        let root_path = PathBuf::from(root.as_ref());
        let dir = root_path.join("uma_factor_tracker_profiles");
        let _ = fs::create_dir_all(&dir);
        let _ = PROFILE_DIR.set(dir);
        catalog::init(root_path.clone());
        discovery::init(get, root_path);
    }
    let mut state = State::default();
    if let Some(cfg) = load_named("default") { state.config = cfg; }
    let _ = STATE.set(Mutex::new(state));
    scan::init(get);
    let _ = WIN_ID.set(unsafe { (api.new_window_id)() });

    unsafe {
        (api.log)(3, c"UmaFactorTracker".as_ptr(), c"Settings UI initialized".as_ptr());
        if !(api.register_menu)(c"Uma Factor Tracker".as_ptr(), Some(open_tracker), std::ptr::null_mut()) {
            (api.log)(2, c"UmaFactorTracker".as_ptr(), c"Menu registration failed".as_ptr());
        }
    }
    InitResult::Ok
}
