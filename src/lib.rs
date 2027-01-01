//! Uma Factor Tracker — Hachimi Edge Plugin API v3.
//! Settings UI and named target-list persistence. Factor scanning is not
//! enabled until the JP IL2CPP screen/data model has been verified.

mod discovery;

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
struct Config { detection_enabled: bool, targets: Vec<Target> }

impl Default for Config {
    fn default() -> Self { Self { detection_enabled: false, targets: Vec::new() } }
}

struct State {
    config: Config,
    add_buf: [c_char; 128],
    profile_buf: [c_char; 64],
    status: String,
}

impl Default for State {
    fn default() -> Self {
        let mut s = Self {
            config: Config::default(),
            add_buf: [0; 128],
            profile_buf: [0; 64],
            status: "Ready. Factor scanning is not connected yet.".into(),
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
        if (api.checkbox)(ui, c"Enable factor detection".as_ptr(), &mut state.config.detection_enabled) {
            state.status = if state.config.detection_enabled {
                "Detection is enabled in settings; screen scanning is not implemented yet.".into()
            } else { "Detection disabled.".into() };
            save_default(&state.config);
        }
        (api.label)(ui, c"The toggle is ready, but factor scanning still needs game-screen integration.".as_ptr());
        (api.separator)(ui);

        (api.heading)(ui, c"Developer".as_ptr());
        if (api.button)(ui, c"Dump factor classes".as_ptr()) {
            discovery::start();
        }
        let dump_status = cstr(&discovery::status());
        (api.label)(ui, dump_status.as_ptr());
        (api.separator)(ui);

        (api.heading)(ui, c"Target skills".as_ptr());
        (api.label)(ui, c"Enter a skill name exactly as shown in-game:".as_ptr());
        (api.text_edit)(ui, state.add_buf.as_mut_ptr(), state.add_buf.len());
        if (api.button)(ui, c"Add target skill".as_ptr()) {
            let name = read_text(&state.add_buf);
            if !name.is_empty() && !state.config.targets.iter().any(|t| t.name.eq_ignore_ascii_case(&name)) {
                state.config.targets.push(Target { name, prioritised: false });
                state.status = "Target added.".into();
                state.add_buf.fill(0);
                save_default(&state.config);
            } else { state.status = "Enter a new, non-empty skill name.".into(); }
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
        }
        if let Some(i) = remove {
            state.config.targets.remove(i);
            state.status = "Target removed.".into();
            save_default(&state.config);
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
                state.config = cfg;
                save_default(&state.config);
                state.status = format!("Loaded '{name}'.");
            } else { state.status = "Could not load that list. Save it first or check its name.".into(); }
        }
        (api.separator)(ui);
        let status = cstr(&state.status);
        (api.label)(ui, status.as_ptr());
        (api.label)(ui, c"Factor counters and on-screen checkmarks are not active until scanning is implemented.".as_ptr());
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
            get_base_dir: req!("hachimi_get_base_dir"),
        }
    };
    if API.set(api).is_err() { return InitResult::Error; }
    let api = API.get().unwrap();

    let base = unsafe { (api.get_base_dir)() };
    if !base.is_null() {
        let root = unsafe { CStr::from_ptr(base) }.to_string_lossy();
        let dir = Path::new(root.as_ref()).join("uma_factor_tracker_profiles");
        let _ = fs::create_dir_all(&dir);
        let _ = PROFILE_DIR.set(dir);
        discovery::init(get, PathBuf::from(root.as_ref()));
    }
    let mut state = State::default();
    if let Some(cfg) = load_named("default") { state.config = cfg; }
    let _ = STATE.set(Mutex::new(state));
    let _ = WIN_ID.set(unsafe { (api.new_window_id)() });

    unsafe {
        (api.log)(3, c"UmaFactorTracker".as_ptr(), c"Settings UI initialized".as_ptr());
        if !(api.register_menu)(c"Uma Factor Tracker".as_ptr(), Some(open_tracker), std::ptr::null_mut()) {
            (api.log)(2, c"UmaFactorTracker".as_ptr(), c"Menu registration failed".as_ptr());
        }
    }
    InitResult::Ok
}window_id)() });

    unsafe {
        (api.log)(3, c"UmaFactorTracker".as_ptr(), c"Settings UI initialized".as_ptr());
        if !(api.register_menu)(c"Uma Factor Tracker".as_ptr(), Some(open_tracker), std::ptr::null_mut()) {
            (api.log)(2, c"UmaFactorTracker".as_ptr(), c"Menu registration failed".as_ptr());
        }
    }
    InitResult::Ok
}
