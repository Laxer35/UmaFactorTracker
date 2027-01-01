//! Uma Factor Tracker — Hachimi Edge Plugin API v3 bootstrap.
//! This initial milestone registers a menu entry. Game factor scanning is
//! intentionally not enabled until the JP IL2CPP data model is verified.

use std::{
    ffi::{c_char, c_void, CStr},
    mem,
    sync::OnceLock,
};

#[repr(i32)]
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum InitResult {
    Error = 0,
    Ok = 1,
}

pub type HachimiGetApiFn = extern "C" fn(name: *const c_char) -> *mut c_void;
pub type GuiMenuCallback = extern "C" fn(userdata: *mut c_void);

struct Api {
    log: unsafe extern "C" fn(i32, *const c_char, *const c_char),
    gui_register_menu_item: unsafe extern "C" fn(
        label: *const c_char,
        callback: Option<GuiMenuCallback>,
        userdata: *mut c_void,
    ) -> bool,
    gui_show_notification: unsafe extern "C" fn(*const c_char) -> bool,
}

static API: OnceLock<Api> = OnceLock::new();

unsafe fn lookup<T: Copy>(get_api: HachimiGetApiFn, name: &CStr) -> Option<T> {
    let ptr = get_api(name.as_ptr());
    if ptr.is_null() {
        return None;
    }
    Some(mem::transmute_copy(&ptr))
}

extern "C" fn on_tracker_clicked(_userdata: *mut c_void) {
    if let Some(api) = API.get() {
        unsafe {
            (api.gui_show_notification)(
                c"Uma Factor Tracker: plugin loaded. Factor scanning is not enabled yet."
                    .as_ptr(),
            );
            (api.log)(3, c"UmaFactorTracker".as_ptr(), c"Menu item clicked".as_ptr());
        }
    }
}

#[no_mangle]
pub extern "C" fn hachimi_init_v3(
    get_api: HachimiGetApiFn,
    version: i32,
) -> InitResult {
    if version < 3 {
        return InitResult::Error;
    }

    let api = unsafe {
        let Some(log) = lookup(get_api, c"log") else {
            return InitResult::Error;
        };
        let Some(gui_register_menu_item) = lookup(get_api, c"gui_register_menu_item") else {
            return InitResult::Error;
        };
        let Some(gui_show_notification) = lookup(get_api, c"gui_show_notification") else {
            return InitResult::Error;
        };
        Api {
            log,
            gui_register_menu_item,
            gui_show_notification,
        }
    };

    if API.set(api).is_err() {
        return InitResult::Error;
    }

    if let Some(api) = API.get() {
        unsafe {
            (api.log)(3, c"UmaFactorTracker".as_ptr(), c"Plugin initialized".as_ptr());
            (api.gui_register_menu_item)(
                c"Uma Factor Tracker".as_ptr(),
                Some(on_tracker_clicked),
                std::ptr::null_mut(),
            );
        }
    }

    InitResult::Ok
}
