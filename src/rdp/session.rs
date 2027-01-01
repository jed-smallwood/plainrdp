//! An embedded session as the app sees it: its helper process, the frames
//! it draws, and input from the view going back to it.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use base64::Engine;
use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use super::ipc::{Display, FromHelper, ToHelper};
use super::view::RdpView;
use crate::displays::{self, Area, Screen};

/// Largest frame side accepted from a helper.
const MAX_FRAME_SIDE: u32 = 16384;
/// Largest pointer side accepted from a helper (RDP's own limit is 384).
const MAX_CURSOR_SIDE: u32 = 1024;
/// How long a resize waits for the size to settle.
const RESIZE_DELAY: Duration = Duration::from_millis(350);

const PTR_FLAGS_MOVE: u16 = 0x0800;
const PTR_FLAGS_DOWN: u16 = 0x8000;
const PTR_FLAGS_BUTTON1: u16 = 0x1000;
const PTR_FLAGS_BUTTON2: u16 = 0x2000;
const PTR_FLAGS_BUTTON3: u16 = 0x4000;
const PTR_FLAGS_WHEEL: u16 = 0x0200;
const PTR_FLAGS_HWHEEL: u16 = 0x0400;
const PTR_FLAGS_WHEEL_NEGATIVE: u16 = 0x0100;
const PTR_XFLAGS_DOWN: u16 = 0x8000;
const PTR_XFLAGS_BUTTON1: u16 = 0x0001;
const PTR_XFLAGS_BUTTON2: u16 = 0x0002;
const KBD_SYNC_SCROLL_LOCK: u32 = 0x01;
const KBD_SYNC_NUM_LOCK: u32 = 0x02;
const KBD_SYNC_CAPS_LOCK: u32 = 0x04;

/// What a session tells the app, besides frames and pointers, which it
/// handles itself.
pub enum Event {
    Connected,
    Cert {
        host: String,
        port: u16,
        common_name: String,
        issuer: String,
        fingerprint: String,
        changed: bool,
        old_fingerprint: String,
        mismatch: bool,
        gateway: bool,
    },
    Auth {
        reason: i32,
        username: String,
        domain: String,
    },
    RemoteClipboard {
        text: Option<String>,
    },
    /// Files copied in the session: where they can be read here.
    RemoteFiles {
        paths: Vec<PathBuf>,
    },
    /// A desktop login wasn't typed: `count` characters can't be.
    TypeRefused {
        count: u32,
    },
    /// FreeRDP's error and the server's reason, by name.
    Ended {
        error: String,
        info: String,
    },
    BadArgs,
    /// The helper stopped without saying why.
    Lost,
}

/// The helper's framebuffer, mapped read-only.
struct Mapping {
    ptr: *const u8,
    len: usize,
    width: u32,
    height: u32,
    stride: u32,
}

impl Mapping {
    /// Maps the frame the helper with process id `pid` announced. The helper
    /// handles data from the server, so nothing it says is trusted: the
    /// name must be one of its own, the geometry sane, and the memory at
    /// least as big as the frame.
    fn open(pid: u32, name: &str, width: u32, height: u32, stride: u32) -> Option<Self> {
        let prefix = format!("/prdp.{pid}.");
        if !name.strip_prefix(&prefix).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())) {
            eprintln!("plainrdp: refused a frame named {name:?}");
            return None;
        }
        if width == 0 || height == 0 || width > MAX_FRAME_SIDE || height > MAX_FRAME_SIDE || (stride as u64) < width as u64 * 4 {
            eprintln!("plainrdp: refused a {width}x{height} frame, stride {stride}");
            return None;
        }
        let len = stride as usize * height as usize;
        let cname = std::ffi::CString::new(name).ok()?;
        unsafe {
            let fd = libc::shm_open(cname.as_ptr(), libc::O_RDONLY, 0);
            if fd < 0 {
                eprintln!("plainrdp: couldn't open {name}: {}", std::io::Error::last_os_error());
                return None;
            }
            // Nobody else needs the name now.
            libc::shm_unlink(cname.as_ptr());
            let mut st: libc::stat = std::mem::zeroed();
            if libc::fstat(fd, &mut st) != 0 || (st.st_size as u64) < len as u64 {
                eprintln!("plainrdp: refused {name}: smaller than its frame");
                libc::close(fd);
                return None;
            }
            let ptr = libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ, libc::MAP_SHARED, fd, 0);
            libc::close(fd);
            if ptr == libc::MAP_FAILED {
                return None;
            }
            Some(Self { ptr: ptr as *const u8, len, width, height, stride })
        }
    }

    fn bytes(&self) -> &[u8] {
        // SAFETY: mapped for `len` bytes until Drop.
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }

    /// The frame as a texture, and parts of it, which share one copy so that
    /// the helper can go on drawing.
    fn textures(&self, parts: &[Area]) -> (gdk::Texture, Vec<gdk::Texture>) {
        let bytes = glib::Bytes::from(self.bytes());
        let stride = self.stride as usize;
        let texture = |area: &Area| {
            let start = area.y as usize * stride + area.x as usize * 4;
            let end = start + (area.height as usize - 1) * stride + area.width as usize * 4;
            let bytes = glib::Bytes::from_bytes(&bytes, start..end);
            gdk::MemoryTexture::new(area.width as i32, area.height as i32, gdk::MemoryFormat::B8g8r8x8, &bytes, stride).upcast()
        };
        let whole = Area { width: self.width, height: self.height, ..Default::default() };
        (texture(&whole), parts.iter().map(texture).collect())
    }

    /// Whether the frame is one flat colour, judged from a 32 x 32 grid of
    /// samples. A server can paint the whole screen one colour while its
    /// login screen starts.
    fn is_blank(&self) -> bool {
        let bytes = self.bytes();
        let read = |x: u32, y: u32| {
            let at = y as usize * self.stride as usize + x as usize * 4;
            u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], 0])
        };
        let first = read(0, 0);
        (0..32u32).all(|j| (0..32u32).all(|i| read(i * (self.width - 1) / 31, j * (self.height - 1) / 31) == first))
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        unsafe { libc::munmap(self.ptr as *mut c_void, self.len) };
    }
}

/// Keys PlainRDP keeps for itself while a session has the keyboard; every
/// other key goes to the session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shortcut {
    /// Ctrl+Alt+Enter: full screen on or off.
    FullScreen,
    /// Ctrl+Alt+L: type the connection's desktop login.
    TypeLogin,
    /// Ctrl+Alt+Home: leave the session for the Overview.
    Overview,
}

impl Shortcut {
    fn of(key: gdk::Key, state: gdk::ModifierType) -> Option<Self> {
        let wanted = gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK;
        let others = gdk::ModifierType::SUPER_MASK | gdk::ModifierType::META_MASK;
        if !state.contains(wanted) || state.intersects(others) {
            return None;
        }
        match key.to_lower() {
            gdk::Key::Return | gdk::Key::KP_Enter => Some(Self::FullScreen),
            gdk::Key::l => Some(Self::TypeLogin),
            gdk::Key::Home | gdk::Key::KP_Home => Some(Self::Overview),
            _ => None,
        }
    }
}

type ShortcutHandler = Box<dyn Fn(Shortcut)>;

/// How often a thumbnail shows a new frame.
const THUMB_INTERVAL: Duration = Duration::from_millis(250);

/// How the desktop follows the tab's size.
#[derive(Clone, Copy)]
pub struct Sizing {
    /// Ask the server to match the tab whenever it's resized.
    pub dynamic: bool,
}

/// A monitor that shows a part of the desktop, and the view that does.
pub struct Place {
    pub monitor: gdk::Monitor,
    pub view: RdpView,
}

/// What a desktop on these monitors is to be like. The first is the primary
/// one. A view that fills its monitor knows best how big it is.
pub fn lay_out(monitors: &[(gdk::Monitor, Option<&RdpView>)]) -> Vec<Display> {
    let screens: Vec<Screen> = monitors
        .iter()
        .map(|(monitor, view)| {
            let g = monitor.geometry();
            let scale = monitor.scale();
            let filled = view.filter(|v| v.is_mapped() && (v.width(), v.height()) == (g.width(), g.height()));
            let scale = filled.and_then(|v| v.native()?.surface()).map_or(scale, |s| s.scale());
            let (width, height) = (g.width() as f64, g.height() as f64);
            Screen { x: g.x() as f64, y: g.y() as f64, width, height, pixels: (width * scale, height * scale), scale }
        })
        .collect();
    displays::arrange(&screens)
}

pub struct Embedded {
    process: gio::Subprocess,
    pid: u32,
    stdin: RefCell<Option<gio::OutputStream>>,
    pub view: RdpView,
    mapping: RefCell<Option<Mapping>>,
    cursors: RefCell<HashMap<u64, gdk::Cursor>>,
    /// The one in use; None is the usual arrow.
    cursor: RefCell<Option<gdk::Cursor>>,
    connected: Cell<bool>,
    ended: Cell<bool>,
    exited: Rc<Cell<bool>>,
    pressed: RefCell<BTreeSet<u16>>,
    redraw_pending: Cell<bool>,
    /// A frame arrived while the view wasn't on screen.
    stale: Cell<bool>,
    resize_generation: Cell<u64>,
    /// The desktop size last asked for or drawn.
    remote: Cell<(u32, u32)>,
    /// The monitors it's on, if that's all of them; the first is `view`'s.
    places: RefCell<Vec<Place>>,
    /// The displays last asked for.
    asked: RefCell<Vec<Display>>,
    scroll: Cell<(f64, f64)>,
    /// Where the pointer last was over the view: scroll events say nowhere.
    pointer: Cell<(f64, f64)>,
    sizing: Sizing,
    on_event: Box<dyn Fn(Event)>,
    on_shortcut: RefCell<Option<ShortcutHandler>>,
    /// Keys whose press was a shortcut: their release isn't sent either.
    swallowed: RefCell<BTreeSet<u16>>,
    /// The session's picture in the Overview, if it's there.
    thumb: glib::WeakRef<RdpView>,
    last_thumb: Cell<Option<Instant>>,
    thumb_pending: Cell<bool>,
}

impl Embedded {
    /// Starts a helper (`plainrdp --session`) with these FreeRDP arguments.
    /// Its own output goes to `log`.
    /// Names the displays it starts on, if that's more than the tab.
    pub fn start(args: Vec<String>, displays: Vec<Display>, log: &Path, sizing: Sizing, on_event: impl Fn(Event) + 'static) -> Result<Rc<Self>, String> {
        let exe = std::env::current_exe().map_err(|e| format!("Couldn't find PlainRDP itself: {e}"))?;
        create_private(log).map_err(|e| format!("Couldn't create the session log {}: {e}", log.display()))?;
        let launcher = gio::SubprocessLauncher::new(gio::SubprocessFlags::STDIN_PIPE | gio::SubprocessFlags::STDOUT_PIPE);
        launcher.set_stderr_file_path(Some(log));
        let process = launcher
            .spawn(&[exe.as_os_str(), std::ffi::OsStr::new("--session")])
            .map_err(|e| format!("Couldn't start the session process: {e}"))?;
        let pid = process.identifier().and_then(|p| p.parse().ok()).unwrap_or(0);

        let this = Rc::new(Self {
            stdin: RefCell::new(process.stdin_pipe()),
            process: process.clone(),
            pid,
            view: RdpView::default(),
            mapping: RefCell::new(None),
            cursors: RefCell::new(HashMap::new()),
            cursor: RefCell::new(None),
            connected: Cell::new(false),
            ended: Cell::new(false),
            exited: Rc::new(Cell::new(false)),
            pressed: RefCell::new(BTreeSet::new()),
            redraw_pending: Cell::new(false),
            stale: Cell::new(false),
            resize_generation: Cell::new(0),
            remote: Cell::new((0, 0)),
            places: RefCell::default(),
            asked: RefCell::new(displays.clone()),
            scroll: Cell::new((0.0, 0.0)),
            pointer: Cell::new((0.0, 0.0)),
            sizing,
            on_event: Box::new(on_event),
            on_shortcut: RefCell::new(None),
            swallowed: RefCell::new(BTreeSet::new()),
            thumb: glib::WeakRef::new(),
            last_thumb: Cell::new(None),
            thumb_pending: Cell::new(false),
        });
        this.send(&ToHelper::Start { args, displays });
        let exited = this.exited.clone();
        process.wait_async(gio::Cancellable::NONE, move |_| exited.set(true));
        this.read_messages();
        this.attach_input(&this.view);
        Ok(this)
    }

    pub fn send(&self, msg: &ToHelper) {
        let mut stdin = self.stdin.borrow_mut();
        if let Some(out) = stdin.as_ref() {
            let mut line = serde_json::to_string(msg).unwrap();
            line.push('\n');
            if out.write_all(line.as_bytes(), gio::Cancellable::NONE).is_err() {
                *stdin = None;
            }
        }
    }

    pub fn is_connected(&self) -> bool {
        self.connected.get()
    }

    /// Whether the desktop shows only one colour so far.
    pub fn is_blank(&self) -> bool {
        self.mapping.borrow().as_ref().is_none_or(Mapping::is_blank)
    }

    /// Asks the helper to end the session; it's killed if it doesn't
    /// within a few seconds (e.g. stuck connecting).
    pub fn disconnect(&self) {
        self.release_all();
        self.send(&ToHelper::Disconnect);
        self.connected.set(false);
        // Closing stdin also tells the helper to stop.
        if let Some(out) = self.stdin.borrow_mut().take() {
            let _ = out.close(gio::Cancellable::NONE);
        }
        let (process, exited) = (self.process.clone(), self.exited.clone());
        glib::timeout_add_local_once(Duration::from_secs(3), move || {
            if !exited.get() {
                process.force_exit();
            }
        });
    }

    fn read_messages(self: &Rc<Self>) {
        let Some(stdout) = self.process.stdout_pipe() else { return };
        let lines = gio::DataInputStream::new(&stdout);
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            loop {
                let line = match lines.read_line_utf8_future(glib::Priority::DEFAULT).await {
                    Ok(Some(line)) => line,
                    _ => break,
                };
                let Some(this) = weak.upgrade() else { return };
                match serde_json::from_str::<FromHelper>(&line) {
                    Ok(msg) => this.on_message(msg),
                    Err(e) => eprintln!("plainrdp: bad message from a session: {e}"),
                }
            }
            if let Some(this) = weak.upgrade()
                && !this.ended.get()
            {
                this.ended.set(true);
                this.connected.set(false);
                (this.on_event)(Event::Lost);
            }
        });
    }

    fn on_message(self: &Rc<Self>, msg: FromHelper) {
        match msg {
            FromHelper::Surface { name, width, height, stride } => {
                *self.mapping.borrow_mut() = Mapping::open(self.pid, &name, width, height, stride);
                if self.mapping.borrow().is_some() {
                    self.remote.set((width, height));
                }
            }
            FromHelper::Dirty { .. } => self.queue_redraw(),
            FromHelper::Connected => {
                self.connected.set(true);
                self.sync_locks();
                (self.on_event)(Event::Connected);
                // The tab may have changed size while connecting.
                self.schedule_resize();
            }
            FromHelper::Cursor { id, width, height, hot_x, hot_y, data } => self.add_cursor(id, width, height, hot_x, hot_y, &data),
            FromHelper::CursorFree { id } => {
                self.cursors.borrow_mut().remove(&id);
            }
            FromHelper::CursorSet { id } => {
                let cursor = match id {
                    0 => gdk::Cursor::from_name("none", None),
                    1 => None,
                    id => self.cursors.borrow().get(&id).cloned(),
                };
                for view in self.views() {
                    view.set_cursor(cursor.as_ref());
                }
                *self.cursor.borrow_mut() = cursor;
            }
            FromHelper::Cert { host, port, common_name, issuer, fingerprint, changed, old_fingerprint, mismatch, gateway, .. } => {
                (self.on_event)(Event::Cert { host, port, common_name, issuer, fingerprint, changed, old_fingerprint, mismatch, gateway })
            }
            FromHelper::Auth { reason, username, domain } => (self.on_event)(Event::Auth { reason, username, domain }),
            FromHelper::RemoteClipboard { text, png: _ } => (self.on_event)(Event::RemoteClipboard { text }),
            FromHelper::RemoteFiles { uris } => (self.on_event)(Event::RemoteFiles { paths: uri_list_paths(&uris) }),
            FromHelper::TypeRefused { count } => (self.on_event)(Event::TypeRefused { count }),
            FromHelper::Ended { error, info } => {
                if !self.ended.replace(true) {
                    self.connected.set(false);
                    (self.on_event)(Event::Ended { error, info });
                }
            }
            FromHelper::BadArgs => {
                if !self.ended.replace(true) {
                    (self.on_event)(Event::BadArgs);
                }
            }
        }
    }

    /// Frames come faster than they can be shown: draw once per idle turn,
    /// and not at all while the view is out of sight.
    fn queue_redraw(self: &Rc<Self>) {
        if self.redraw_pending.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(this) = weak.upgrade() {
                this.redraw_pending.set(false);
                this.draw();
            }
        });
    }

    fn draw(self: &Rc<Self>) {
        let view = self.views().iter().any(|v| v.is_mapped());
        // Thumbnails needn't show every frame.
        let thumb = self.thumb.upgrade().filter(|t| t.is_mapped());
        let thumb_due = thumb.is_some() && self.last_thumb.get().is_none_or(|t| t.elapsed() >= THUMB_INTERVAL);
        if thumb.is_some() && !thumb_due && !self.thumb_pending.replace(true) {
            let weak = Rc::downgrade(self);
            glib::timeout_add_local_once(THUMB_INTERVAL, move || {
                if let Some(this) = weak.upgrade() {
                    this.thumb_pending.set(false);
                    this.draw();
                }
            });
        }
        if !view && !thumb_due {
            self.stale.set(true);
            return;
        }
        self.stale.set(false);
        let parts = self.parts();
        let Some((texture, pieces)) = self.mapping.borrow().as_ref().map(|m| m.textures(&parts)) else { return };
        if !self.places.borrow().is_empty() {
            // Until the computer has changed the desktop, or if it doesn't,
            // all of it is in the first.
            self.view.set_texture(Some(pieces.first().unwrap_or(&texture).clone()));
            for (i, place) in self.places.borrow().iter().enumerate().skip(1) {
                place.view.set_texture(pieces.get(i).cloned());
            }
        } else if view {
            self.view.set_texture(Some(texture.clone()));
        } else {
            // Kept for when the view is shown again.
            self.view.keep_texture(texture.clone());
        }
        if let Some(thumb) = thumb.filter(|_| thumb_due) {
            thumb.set_texture(Some(texture));
            self.last_thumb.set(Some(Instant::now()));
        }
    }

    /// Shows the session in `thumb` too, for the Overview, a few times a
    /// second while it's on screen.
    pub fn set_thumbnail(self: &Rc<Self>, thumb: &RdpView) {
        thumb.set_texture(self.mapping.borrow().as_ref().map(|m| m.textures(&[]).0));
        self.thumb.set(Some(thumb));
        self.last_thumb.set(None);
        let weak = Rc::downgrade(self);
        thumb.connect_map(move |_| {
            if let Some(this) = weak.upgrade() {
                this.last_thumb.set(None);
                this.draw();
            }
        });
    }

    /// What to do with the keys PlainRDP keeps for itself (see `Shortcut`).
    pub fn on_shortcut(&self, f: impl Fn(Shortcut) + 'static) {
        *self.on_shortcut.borrow_mut() = Some(Box::new(f));
    }

    fn add_cursor(&self, id: u64, width: u32, height: u32, hot_x: u32, hot_y: u32, data: &str) {
        // The helper isn't trusted: without the cap the product can wrap.
        if width == 0 || height == 0 || width > MAX_CURSOR_SIDE || height > MAX_CURSOR_SIDE {
            return;
        }
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) else { return };
        if bytes.len() < width as usize * height as usize * 4 {
            return;
        }
        let texture = gdk::MemoryTexture::new(
            width as i32,
            height as i32,
            gdk::MemoryFormat::B8g8r8a8Premultiplied,
            &glib::Bytes::from_owned(bytes),
            width as usize * 4,
        );
        let cursor = gdk::Cursor::from_texture(&texture, hot_x.min(width - 1) as i32, hot_y.min(height - 1) as i32, None);
        self.cursors.borrow_mut().insert(id, cursor);
    }

    // -- Size ------------------------------------------------------------------

    /// The view's size in device pixels and its scale in percent, or all
    /// monitors.
    fn wanted(&self) -> Option<Vec<Display>> {
        let places = self.places.borrow();
        if !places.is_empty() {
            return Some(lay_out(&places.iter().map(|p| (p.monitor.clone(), Some(&p.view))).collect::<Vec<_>>()));
        }
        let scale = self.view.native().and_then(|n| n.surface()).map_or(1.0, |s| s.scale());
        let (w, h) = (self.view.width() as f64 * scale, self.view.height() as f64 * scale);
        if w < 200.0 || h < 200.0 {
            return None;
        }
        Some(vec![displays::display((w.floor(), h.floor()), scale)])
    }

    fn schedule_resize(self: &Rc<Self>) {
        let generation = self.resize_generation.get() + 1;
        self.resize_generation.set(generation);
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(RESIZE_DELAY, move || {
            let Some(this) = weak.upgrade() else { return };
            if this.resize_generation.get() != generation || !this.connected.get() || !this.sizing.dynamic {
                return;
            }
            let Some(displays) = this.wanted() else { return };
            let size = displays::size(&displays);
            // One display is as asked for if the desktop has its size.
            let several = displays.len() > 1 || this.asked.borrow().len() > 1;
            if this.remote.get() != size || several && *this.asked.borrow() != displays {
                this.remote.set(size);
                *this.asked.borrow_mut() = displays.clone();
                this.send(&ToHelper::LayOut { displays });
                // The parts may be others of the same desktop.
                this.queue_redraw();
            }
        });
    }

    // -- All monitors ----------------------------------------------------------

    fn views(&self) -> Vec<RdpView> {
        let others = self.places.borrow().iter().skip(1).map(|p| p.view.clone()).collect::<Vec<_>>();
        std::iter::once(self.view.clone()).chain(others).collect()
    }

    /// Another view of the session, for `set_places`.
    pub fn add_view(self: &Rc<Self>) -> RdpView {
        let view = RdpView::default();
        self.attach_input(&view);
        view.set_cursor(self.cursor.borrow().as_ref());
        view
    }

    /// Spreads the desktop over monitors, or with none, puts it back in the
    /// one view. The first has to be `view`.
    pub fn set_places(self: &Rc<Self>, places: Vec<Place>) {
        if places.is_empty() && self.places.borrow().is_empty() {
            return;
        }
        *self.places.borrow_mut() = places;
        self.queue_redraw();
        self.schedule_resize();
    }

    /// The part of the desktop that each place shows; none if the desktop
    /// isn't as asked for (yet).
    fn parts(&self) -> Vec<Area> {
        let (places, asked) = (self.places.borrow(), self.asked.borrow());
        let size = self.mapping.borrow().as_ref().map(|m| (m.width, m.height));
        if places.len() < 2 || places.len() != asked.len() || size != Some(displays::size(&asked)) {
            return Vec::new();
        }
        displays::parts(&asked)
    }

    /// A point in one of the views as a desktop pixel. While a button is
    /// down, the pointer can be on another monitor than that view's.
    fn to_remote(&self, view: &RdpView, x: f64, y: f64) -> Option<(u16, u16)> {
        let parts = self.parts();
        let places = self.places.borrow();
        let Some(here) = places.iter().position(|p| &p.view == view).filter(|i| *i < parts.len()) else {
            return view.to_remote(x, y);
        };
        let g = places[here].monitor.geometry();
        let (gx, gy) = (g.x() as f64 + x, g.y() as f64 + y);
        let inside = |p: &Place| {
            let g = p.monitor.geometry();
            let (x, y) = (gx - g.x() as f64, gy - g.y() as f64);
            x >= 0.0 && y >= 0.0 && x < g.width() as f64 && y < g.height() as f64
        };
        let there = places.iter().position(inside).unwrap_or(here);
        let g = places[there].monitor.geometry();
        let (x, y) = places[there].view.to_remote(gx - g.x() as f64, gy - g.y() as f64)?;
        let part = parts[there];
        let add = |v: u16, start: u32| (v as u32 + start).min(u16::MAX as u32) as u16;
        Some((add(x, part.x), add(y, part.y)))
    }

    // -- Input -----------------------------------------------------------------

    fn key(&self, code: u16, down: bool) {
        if !self.connected.get() {
            return;
        }
        // A press of a key already down is the keyboard repeating it.
        let repeat = {
            let mut pressed = self.pressed.borrow_mut();
            if down {
                !pressed.insert(code)
            } else {
                pressed.remove(&code);
                false
            }
        };
        self.send(&ToHelper::Key { code, down, repeat });
    }

    /// Lets go of every key held down, e.g. when the view loses focus, so
    /// the remote side doesn't think Ctrl is still pressed.
    pub fn release_all(&self) {
        let held: Vec<u16> = std::mem::take(&mut *self.pressed.borrow_mut()).into_iter().collect();
        for code in held {
            self.send(&ToHelper::Key { code, down: false, repeat: false });
        }
    }

    fn sync_locks(&self) {
        let Some(keyboard) = self.view.display().default_seat().and_then(|s| s.keyboard()) else { return };
        let mut flags = 0;
        if keyboard.is_caps_locked() {
            flags |= KBD_SYNC_CAPS_LOCK;
        }
        if keyboard.is_num_locked() {
            flags |= KBD_SYNC_NUM_LOCK;
        }
        if keyboard.is_scroll_locked() {
            flags |= KBD_SYNC_SCROLL_LOCK;
        }
        self.send(&ToHelper::SyncLocks { flags });
    }

    fn mouse(&self, view: &RdpView, flags: u16, x: f64, y: f64, ext: bool) {
        if !self.connected.get() {
            return;
        }
        if let Some((x, y)) = self.to_remote(view, x, y) {
            self.send(&ToHelper::Mouse { flags, x, y, ext });
        }
    }

    /// Scroll amounts in wheel units (120 a notch), up and right positive.
    fn scroll(&self, view: &RdpView, dx: f64, dy: f64, x: f64, y: f64) {
        let (mut ax, mut ay) = self.scroll.get();
        ax += dx;
        ay += dy;
        for (acc, base) in [(&mut ay, PTR_FLAGS_WHEEL), (&mut ax, PTR_FLAGS_HWHEEL)] {
            while acc.abs() >= 1.0 {
                let step = acc.abs().min(255.0).floor();
                let flags = if *acc > 0.0 { base | step as u16 } else { base | PTR_FLAGS_WHEEL_NEGATIVE | ((0x100 - step as u16) & 0xFF) };
                self.mouse(view, flags, x, y, false);
                *acc -= step * acc.signum();
            }
        }
        self.scroll.set((ax, ay));
    }

    fn attach_input(self: &Rc<Self>, view: &RdpView) {

        let weak = Rc::downgrade(self);
        view.on_resize(move |_, _| {
            if let Some(this) = weak.upgrade() {
                this.schedule_resize();
            }
        });
        let weak = Rc::downgrade(self);
        view.connect_map(move |_| {
            if let Some(this) = weak.upgrade()
                && this.stale.get()
            {
                this.draw();
            }
        });

        // Every key goes to the session while it has the focus, shortcuts
        // included, as in other Remote Desktop clients.
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, code, state| {
            let Some(this) = weak.upgrade() else { return glib::Propagation::Stop };
            if let Some(shortcut) = Shortcut::of(key, state) {
                // Its keys are let go remotely, so Ctrl isn't left held.
                this.swallowed.borrow_mut().insert(code as u16);
                this.release_all();
                if let Some(f) = &*this.on_shortcut.borrow() {
                    f(shortcut);
                }
                return glib::Propagation::Stop;
            }
            this.key(code as u16, true);
            glib::Propagation::Stop
        });
        let weak = Rc::downgrade(self);
        keys.connect_key_released(move |_, _, code, _| {
            if let Some(this) = weak.upgrade()
                && !this.swallowed.borrow_mut().remove(&(code as u16))
            {
                this.key(code as u16, false);
            }
        });
        view.add_controller(keys);

        let focus = gtk::EventControllerFocus::new();
        let weak = Rc::downgrade(self);
        focus.connect_enter(move |_| {
            if let Some(this) = weak.upgrade()
                && this.connected.get()
            {
                this.sync_locks();
            }
        });
        let weak = Rc::downgrade(self);
        focus.connect_leave(move |_| {
            let Some(this) = weak.upgrade() else { return };
            if this.places.borrow().is_empty() {
                return this.release_all();
            }
            // Keys stay down if the keyboard goes to another of its windows.
            let weak = Rc::downgrade(&this);
            glib::idle_add_local_once(move || {
                if let Some(this) = weak.upgrade()
                    && !this.views().iter().any(|v| v.has_focus())
                {
                    this.release_all();
                }
            });
        });
        view.add_controller(focus);

        let motion = gtk::EventControllerMotion::new();
        let weak = Rc::downgrade(self);
        motion.connect_motion(move |motion, x, y| {
            if let Some(this) = weak.upgrade()
                && let Some(view) = motion.widget().and_downcast::<RdpView>()
            {
                this.pointer.set((x, y));
                this.mouse(&view, PTR_FLAGS_MOVE, x, y, false);
            }
        });
        view.add_controller(motion);

        // Raw presses and releases: a click gesture would drop the release
        // of a press that turned into a drag.
        let buttons = gtk::EventControllerLegacy::new();
        let weak = Rc::downgrade(self);
        buttons.connect_event(move |controller, event| {
            let (Some(this), Some(view)) = (weak.upgrade(), controller.widget().and_downcast::<RdpView>()) else {
                return glib::Propagation::Proceed;
            };
            let down = match event.event_type() {
                gdk::EventType::ButtonPress => true,
                gdk::EventType::ButtonRelease => false,
                gdk::EventType::Scroll => return this.on_scroll(&view, controller, event),
                _ => return glib::Propagation::Proceed,
            };
            let Some(button) = event.downcast_ref::<gdk::ButtonEvent>().map(|b| b.button()) else {
                return glib::Propagation::Proceed;
            };
            let Some((x, y)) = widget_point(controller, event) else { return glib::Propagation::Proceed };
            if down {
                view.grab_focus();
            }
            let press = if down { PTR_FLAGS_DOWN } else { 0 };
            let xpress = if down { PTR_XFLAGS_DOWN } else { 0 };
            match button {
                1 => this.mouse(&view, PTR_FLAGS_BUTTON1 | press, x, y, false),
                2 => this.mouse(&view, PTR_FLAGS_BUTTON3 | press, x, y, false),
                3 => this.mouse(&view, PTR_FLAGS_BUTTON2 | press, x, y, false),
                8 => this.mouse(&view, PTR_XFLAGS_BUTTON1 | xpress, x, y, true),
                9 => this.mouse(&view, PTR_XFLAGS_BUTTON2 | xpress, x, y, true),
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        view.add_controller(buttons);
    }

    fn on_scroll(&self, view: &RdpView, controller: &gtk::EventControllerLegacy, event: &gdk::Event) -> glib::Propagation {
        let Some(scroll) = event.downcast_ref::<gdk::ScrollEvent>() else { return glib::Propagation::Proceed };
        // GTK's scroll events carry no position: it's where the pointer is.
        let (x, y) = widget_point(controller, event).unwrap_or_else(|| self.pointer.get());
        let (dx, dy) = match scroll.direction() {
            gdk::ScrollDirection::Up => (0.0, 120.0),
            gdk::ScrollDirection::Down => (0.0, -120.0),
            gdk::ScrollDirection::Left => (-120.0, 0.0),
            gdk::ScrollDirection::Right => (120.0, 0.0),
            _ => {
                let (dx, dy) = scroll.deltas();
                // A wheel reports notches; a touchpad reports pixels.
                let factor = if scroll.unit() == gdk::ScrollUnit::Wheel { 120.0 } else { 4.0 };
                (dx * factor, -dy * factor)
            }
        };
        self.scroll(view, dx, dy, x, y);
        glib::Propagation::Stop
    }
}

impl Drop for Embedded {
    /// Ends the helper as `disconnect` does, so FreeRDP can clean up after
    /// itself, and kills it only if it's still there a few seconds later.
    fn drop(&mut self) {
        if self.exited.get() {
            return;
        }
        if let Some(out) = self.stdin.borrow_mut().take() {
            let _ = out.close(gio::Cancellable::NONE);
        }
        let (process, exited) = (self.process.clone(), self.exited.clone());
        glib::timeout_add_local_once(Duration::from_secs(3), move || {
            if !exited.get() {
                process.force_exit();
            }
        });
    }
}

/// Where an event happened, in the coordinates of the controller's widget.
fn widget_point(controller: &gtk::EventControllerLegacy, event: &gdk::Event) -> Option<(f64, f64)> {
    let widget = controller.widget()?;
    let native = widget.native()?;
    let (x, y) = event.position()?;
    let (sx, sy) = native.surface_transform();
    let p = native.compute_point(&widget, &gtk::graphene::Point::new((x - sx) as f32, (y - sy) as f32))?;
    Some((p.x() as f64, p.y() as f64))
}

/// The local paths of a text/uri-list's file:// URIs. FreeRDP escapes only
/// a few characters (`%` among them), so spaces and the like may be bare.
fn uri_list_paths(list: &str) -> Vec<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    list.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| l.strip_prefix("file://"))
        // file:///path, or file://localhost/path
        .filter_map(|rest| rest.find('/').map(|i| &rest[i..]))
        .map(|path| {
            let bytes = path.as_bytes();
            let mut out = Vec::with_capacity(bytes.len());
            let mut i = 0;
            while i < bytes.len() {
                let hex = |b: u8| (b as char).to_digit(16);
                if bytes[i] == b'%'
                    && let (Some(h), Some(l)) = (bytes.get(i + 1).and_then(|&b| hex(b)), bytes.get(i + 2).and_then(|&b| hex(b)))
                {
                    out.push((h * 16 + l) as u8);
                    i += 3;
                    continue;
                }
                out.push(bytes[i]);
                i += 1;
            }
            PathBuf::from(std::ffi::OsString::from_vec(out))
        })
        .collect()
}

/// Creates (or empties) a file only the user can read.
fn create_private(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
    file.set_permissions(std::fs::Permissions::from_mode(0o600))
}

#[cfg(test)]
mod tests {
    use super::{Mapping, PathBuf, uri_list_paths};

    /// A Mapping over a Vec; forgotten after use, since Drop would munmap it.
    fn with_frame(pixels: &[u32], width: u32, height: u32, check: impl FnOnce(&Mapping)) {
        let m = Mapping { ptr: pixels.as_ptr() as *const u8, len: pixels.len() * 4, width, height, stride: width * 4 };
        check(&m);
        std::mem::forget(m);
    }

    #[test]
    fn tells_blank_frames_apart() {
        // White, with the X byte varying: still one colour.
        let mut white: Vec<u32> = (0..640 * 480).map(|i| 0x00FF_FFFF | ((i as u32 & 1) << 24)).collect();
        with_frame(&white, 640, 480, |m| assert!(m.is_blank()));
        // One pixel off at the bottom-right corner, which the grid samples.
        white[640 * 480 - 1] = 0x0020_2020;
        with_frame(&white, 640, 480, |m| assert!(!m.is_blank()));
    }

    #[test]
    fn refuses_frames_a_helper_shouldnt_send() {
        let pid = std::process::id();
        // Another process's name, or none of ours.
        assert!(Mapping::open(pid, "/other", 10, 10, 40).is_none());
        assert!(Mapping::open(pid + 1, &format!("/prdp.{pid}.1"), 10, 10, 40).is_none());
        assert!(Mapping::open(pid, &format!("/prdp.{pid}.1/../x"), 10, 10, 40).is_none());
        // Rows narrower than the frame, or a frame too big.
        assert!(Mapping::open(pid, &format!("/prdp.{pid}.1"), 100, 100, 399).is_none());
        assert!(Mapping::open(pid, &format!("/prdp.{pid}.1"), 20000, 1, 80000).is_none());
        // Memory smaller than the frame it claims to hold.
        let name = format!("/prdp.{pid}.999");
        let cname = std::ffi::CString::new(name.clone()).unwrap();
        unsafe {
            let fd = libc::shm_open(cname.as_ptr(), libc::O_CREAT | libc::O_RDWR, 0o600);
            assert!(fd >= 0);
            assert_eq!(libc::ftruncate(fd, 4096), 0);
            libc::close(fd);
        }
        assert!(Mapping::open(pid, &name, 400, 400, 1600).is_none());
        unsafe { libc::shm_unlink(cname.as_ptr()) };
    }

    #[test]
    fn reads_freerdp_uri_lists() {
        let list = "file:///tmp/.1.0x1/4294967296/a b.txt\r\nfile:///tmp/.1.0x1/4294967296/100%25 #1%23\r\n\r\n";
        assert_eq!(
            uri_list_paths(list),
            vec![PathBuf::from("/tmp/.1.0x1/4294967296/a b.txt"), PathBuf::from("/tmp/.1.0x1/4294967296/100% #1#")]
        );
        assert_eq!(uri_list_paths("file://localhost/home/x%C3%A4\n# comment\nhttps://example.com/\n"), vec![PathBuf::from("/home/xä")]);
    }
}
