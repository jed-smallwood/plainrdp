//! Messages between the app and a session helper process, one JSON object
//! per line: the app writes to the helper's stdin, the helper replies on a
//! private copy of its stdout. Frames don't travel here: the helper writes
//! pixels into shared memory and only says which part changed.

use serde::{Deserialize, Serialize};

/// A place for the desktop, in pixels. The primary one is at 0, 0. The scale
/// is in percent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Display {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub scale: u32,
    pub primary: bool,
}

/// App → helper.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "t")]
pub enum ToHelper {
    /// First message: FreeRDP arguments (without argv[0]).
    Start {
        args: Vec<String>,
        /// What the desktop is on, if that's several monitors.
        #[serde(default)]
        displays: Vec<Display>,
    },
    /// XKB keycode (evdev + 8), as GDK reports it.
    Key { code: u16, down: bool, repeat: bool },
    /// Caps Lock etc. (RDP `KBD_SYNC_*` flags).
    SyncLocks { flags: u32 },
    /// RDP pointer flags and desktop coordinates. `ext` for buttons 4/5.
    Mouse { flags: u16, x: u16, y: u16, ext: bool },
    /// The displays that the desktop is to be on. A tab is one too.
    LayOut { displays: Vec<Display> },
    /// What the local clipboard holds, to offer the remote session: text,
    /// a picture (base64 PNG) and/or files (a text/uri-list).
    Clipboard {
        text: Option<String>,
        png: Option<String>,
        #[serde(default)]
        files: Option<String>,
    },
    /// Text to type into the session as key presses (a desktop login),
    /// then Return if `enter`. Nothing is typed if any of it, or of `check`
    /// (text to be typed next, such as the password), can't be.
    TypeText { text: String, enter: bool, check: Option<String> },
    /// Answer to `Cert`: 1 accept and remember, 2 accept once, 0 refuse.
    CertReply { accept: u32 },
    /// Answer to `Auth`; `ok: false` cancels.
    AuthReply { ok: bool, username: String, password: String, domain: String },
    Disconnect,
}

/// Helper → app.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "t")]
pub enum FromHelper {
    /// The framebuffer is in a new shared memory segment (BGRX).
    Surface { name: String, width: u32, height: u32, stride: u32 },
    /// Pixels changed inside this rectangle.
    Dirty { x: i32, y: i32, w: i32, h: i32 },
    Connected,
    /// A pointer shape, base64 premultiplied BGRA.
    Cursor { id: u64, width: u32, height: u32, hot_x: u32, hot_y: u32, data: String },
    CursorFree { id: u64 },
    /// 0 hides the pointer, 1 is the default arrow.
    CursorSet { id: u64 },
    Cert {
        host: String,
        port: u16,
        common_name: String,
        subject: String,
        issuer: String,
        fingerprint: String,
        changed: bool,
        old_fingerprint: String,
        /// The certificate is for another name than the one connected to.
        #[serde(default)]
        mismatch: bool,
        /// The certificate is the gateway's, not the computer's.
        #[serde(default)]
        gateway: bool,
    },
    Auth { reason: i32, username: String, domain: String },
    /// Copied in the session: text and/or a picture (base64 PNG).
    RemoteClipboard { text: Option<String>, png: Option<String> },
    /// Files copied in the session, as a text/uri-list of where they can
    /// be read here: a folder FreeRDP fills from the server on demand.
    RemoteFiles { uris: String },
    /// A `TypeText` wasn't typed: `count` characters can't be, because
    /// the server doesn't take Unicode key events.
    TypeRefused { count: u32 },
    /// The session is over. Names are FreeRDP's, e.g.
    /// "ERRCONNECT_LOGON_FAILURE" and "ERRINFO_LOGOFF_BY_USER".
    Ended { error: String, info: String },
    /// The arguments were rejected before connecting.
    BadArgs,
}
