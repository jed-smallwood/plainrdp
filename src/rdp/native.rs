//! Declarations for native/session.c, the C layer over libfreerdp.

use std::ffi::{CStr, CString, c_char, c_int, c_void};

use super::ipc::Display;

#[repr(C)]
pub struct PrContext {
    _private: [u8; 0],
}

type CertFn = unsafe extern "C" fn(
    *mut c_void,
    *const c_char,
    u16,
    *const c_char,
    *const c_char,
    *const c_char,
    *const c_char,
    c_int,
    *const c_char,
    u32,
) -> u32;

type AuthFn = unsafe extern "C" fn(
    *mut c_void,
    c_int,
    *const c_char,
    *const c_char,
    *mut c_char,
    usize,
    *mut c_char,
    usize,
    *mut c_char,
    usize,
) -> c_int;

#[repr(C)]
pub struct PrCallbacks {
    pub user: *mut c_void,
    pub frame: Option<unsafe extern "C" fn(*mut c_void, *const u8, u32, u32, u32, i32, i32, i32, i32)>,
    pub pointer_new: Option<unsafe extern "C" fn(*mut c_void, u64, *const u8, u32, u32, u32, u32)>,
    pub pointer_free: Option<unsafe extern "C" fn(*mut c_void, u64)>,
    pub pointer_set: Option<unsafe extern "C" fn(*mut c_void, u64)>,
    pub verify_cert: Option<CertFn>,
    pub authenticate: Option<AuthFn>,
    pub poll: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Text (may be null) and a PNG (may be null) copied in the session.
    pub remote_clipboard: Option<unsafe extern "C" fn(*mut c_void, *const c_char, *const u8, usize)>,
    pub connected: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Files copied in the session, as a text/uri-list.
    pub remote_files: Option<unsafe extern "C" fn(*mut c_void, *const c_char)>,
}

/// PrDisplay.
#[repr(C)]
pub struct PrDisplay {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    scale: u32,
    primary: i32,
}

impl From<&Display> for PrDisplay {
    fn from(d: &Display) -> Self {
        Self {
            x: d.x,
            y: d.y,
            width: d.width,
            height: d.height,
            scale: d.scale,
            primary: d.primary as i32,
        }
    }
}

unsafe extern "C" {
    /// From libfreerdp itself, so it names the library actually loaded.
    pub fn freerdp_get_version_string() -> *const c_char;
    /// The options libfreerdp was built with, e.g. "... WITH_GFX_H264=ON ...".
    pub fn freerdp_get_build_config() -> *const c_char;
    /// The name FreeRDP files things under, e.g. its folders of copied files.
    pub fn freerdp_getApplicationDetailsString() -> *const c_char;
    pub fn pr_new(argc: c_int, argv: *mut *mut c_char, cb: *const PrCallbacks) -> *mut PrContext;
    pub fn pr_free(pc: *mut PrContext);
    pub fn pr_wake(pc: *mut PrContext);
    pub fn pr_stop(pc: *mut PrContext);
    pub fn pr_start_on(pc: *mut PrContext, displays: *const PrDisplay, count: usize) -> c_int;
    pub fn pr_run(pc: *mut PrContext) -> u32;
    pub fn pr_error_info(pc: *mut PrContext) -> u32;
    pub fn pr_error_name(code: u32) -> *const c_char;
    pub fn pr_error_info_name(code: u32) -> *const c_char;
    pub fn pr_key(pc: *mut PrContext, down: c_int, repeat: c_int, keycode: u32);
    pub fn pr_sync_locks(pc: *mut PrContext, flags: u32);
    pub fn pr_mouse(pc: *mut PrContext, flags: u16, x: u16, y: u16);
    pub fn pr_mouse_ext(pc: *mut PrContext, flags: u16, x: u16, y: u16);
    pub fn pr_lay_out(pc: *mut PrContext, displays: *const PrDisplay, count: usize);
    /// Text, a PNG and a text/uri-list of files: each may be null.
    pub fn pr_set_local_clipboard(pc: *mut PrContext, utf8: *const c_char, png: *const u8, png_len: usize, uri_list: *const c_char);
    /// Types text as key presses, then Return if asked. All or nothing:
    /// returns how many characters it couldn't type (0 when it typed).
    pub fn pr_type_text(pc: *mut PrContext, utf8: *const c_char, press_enter: c_int) -> u32;
    pub fn pr_unicode_input(pc: *mut PrContext) -> c_int;
    /// How many characters of text pr_type_text can't type here.
    pub fn pr_untypable(pc: *mut PrContext, utf8: *const c_char) -> u32;
}

pub fn cstr(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap()
}

/// # Safety
/// `p` must be null or a valid NUL-terminated string.
pub unsafe fn from_c(p: *const c_char) -> String {
    if p.is_null() { String::new() } else { unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned() }
}
