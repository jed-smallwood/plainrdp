//! Embedded sessions: each runs FreeRDP in a helper process
//! (`plainrdp --session`) that draws into shared memory, shown in a tab.

pub mod helper;
pub mod ipc;
mod native;
pub mod picture;
pub mod session;
mod shrink;
pub mod view;

/// The FreeRDP library version, as loaded at run time.
pub fn freerdp_version() -> String {
    unsafe { native::from_c(native::freerdp_get_version_string()) }
}

/// Whether the FreeRDP library can decode H.264. Ubuntu's can't.
pub fn has_h264() -> bool {
    let config = unsafe { native::from_c(native::freerdp_get_build_config()) };
    config.split_whitespace().any(|option| option == "WITH_GFX_H264=ON")
}
