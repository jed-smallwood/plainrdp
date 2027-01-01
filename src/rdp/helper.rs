//! The session helper: `plainrdp --session`, one process per embedded
//! session.
//!
//! Running each session in its own process means a FreeRDP crash or hang
//! ends only that session. The helper reads its FreeRDP arguments and then
//! input events from stdin, renders the remote desktop into shared memory,
//! and reports events on a private copy of stdout. Its own stdout and
//! stderr both go to the session log.

use std::collections::VecDeque;
use std::ffi::{CString, c_char, c_int, c_void};
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::os::fd::FromRawFd;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use base64::Engine;

use super::ipc::{Display, FromHelper, ToHelper};
use super::native::{self, PrCallbacks, PrContext};

enum Reply {
    Cert(u32),
    Auth { ok: bool, username: String, password: String, domain: String },
    Cancel,
}

struct Shared {
    pc: AtomicPtr<PrContext>,
    queue: Mutex<VecDeque<ToHelper>>,
}

struct Shm {
    ptr: *mut u8,
    len: usize,
    width: u32,
    height: u32,
    stride: u32,
}

struct Helper {
    out: Mutex<File>,
    /// The app stopped reading: the session is ending.
    gone: AtomicBool,
    shared: Arc<Shared>,
    replies: Receiver<Reply>,
    shm: Option<Shm>,
    /// Every segment made, unlinked at exit in case the app never did.
    shm_names: Vec<String>,
    shm_count: u32,
}

impl Helper {
    fn send(&self, msg: &FromHelper) {
        let mut line = serde_json::to_string(msg).unwrap();
        line.push('\n');
        if self.gone.load(Ordering::Acquire) {
            return;
        }
        let mut out = self.out.lock().unwrap();
        if out.write_all(line.as_bytes()).and_then(|_| out.flush()).is_err() {
            // The app is gone: end the session, letting FreeRDP clean up
            // (it unmounts the folder of copied files).
            self.gone.store(true, Ordering::Release);
            let pc = self.shared.pc.load(Ordering::Acquire);
            if !pc.is_null() {
                unsafe { native::pr_stop(pc) };
            }
        }
    }

    fn pc(&self) -> *mut PrContext {
        self.shared.pc.load(Ordering::Acquire)
    }

    fn ensure_shm(&mut self, width: u32, height: u32, stride: u32) -> bool {
        if let Some(s) = &self.shm
            && s.width == width
            && s.height == height
            && s.stride == stride
        {
            return true;
        }
        if let Some(old) = self.shm.take() {
            unsafe { libc::munmap(old.ptr as *mut c_void, old.len) };
        }
        let len = stride as usize * height as usize;
        if len == 0 {
            return false;
        }
        self.shm_count += 1;
        let name = format!("/prdp.{}.{}", std::process::id(), self.shm_count);
        let cname = CString::new(name.clone()).unwrap();
        unsafe {
            let fd = libc::shm_open(cname.as_ptr(), libc::O_CREAT | libc::O_EXCL | libc::O_RDWR, 0o600 as libc::c_uint);
            if fd < 0 {
                eprintln!("plainrdp: shm_open failed: {}", std::io::Error::last_os_error());
                return false;
            }
            if libc::ftruncate(fd, len as libc::off_t) != 0 {
                eprintln!("plainrdp: ftruncate failed: {}", std::io::Error::last_os_error());
                libc::close(fd);
                libc::shm_unlink(cname.as_ptr());
                return false;
            }
            let ptr = libc::mmap(ptr::null_mut(), len, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, fd, 0);
            libc::close(fd);
            if ptr == libc::MAP_FAILED {
                eprintln!("plainrdp: mmap failed: {}", std::io::Error::last_os_error());
                libc::shm_unlink(cname.as_ptr());
                return false;
            }
            self.shm = Some(Shm { ptr: ptr as *mut u8, len, width, height, stride });
        }
        self.shm_names.push(name.clone());
        eprintln!("plainrdp: desktop is {width}x{height}");
        self.send(&FromHelper::Surface { name, width, height, stride });
        true
    }

    fn cleanup(&mut self) {
        if let Some(s) = self.shm.take() {
            unsafe { libc::munmap(s.ptr as *mut c_void, s.len) };
        }
        for name in &self.shm_names {
            let c = CString::new(name.as_str()).unwrap();
            unsafe { libc::shm_unlink(c.as_ptr()) };
        }
    }
}

/// Unmounts folders of copied files left by helpers that died before
/// FreeRDP could (killed, or crashed). FreeRDP names them
/// `<temp>/<its name>.<pid>.<address>`; only those of processes that are
/// gone are touched.
fn sweep_clipboard_folders() {
    let name = unsafe { native::from_c(native::freerdp_getApplicationDetailsString()) };
    if name.is_empty() {
        return;
    }
    let prefix = std::env::temp_dir().join(format!("{name}."));
    let Some(prefix) = prefix.to_str() else { return };
    let Ok(mounts) = std::fs::read_to_string("/proc/self/mounts") else { return };
    for line in mounts.lines() {
        let mut fields = line.split(' ');
        let (Some(_), Some(point), Some(kind)) = (fields.next(), fields.next(), fields.next()) else { continue };
        if kind != "fuse" {
            continue;
        }
        let Some(rest) = point.strip_prefix(prefix) else { continue };
        let Some(pid) = rest.split('.').next().and_then(|p| p.parse::<libc::pid_t>().ok()) else { continue };
        let alive = unsafe { libc::kill(pid, 0) } == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
        if alive {
            continue;
        }
        let ok = std::process::Command::new("fusermount3").args(["-u", "-z", point]).status().is_ok_and(|s| s.success());
        if ok {
            let _ = std::fs::remove_dir(point);
            eprintln!("plainrdp: unmounted a folder of copied files left by an earlier session");
        }
    }
}

unsafe fn helper<'a>(user: *mut c_void) -> &'a mut Helper {
    unsafe { &mut *(user as *mut Helper) }
}

unsafe extern "C" fn cb_frame(user: *mut c_void, data: *const u8, width: u32, height: u32, stride: u32, x: i32, y: i32, w: i32, h: i32) {
    let h_ = unsafe { helper(user) };
    if !h_.ensure_shm(width, height, stride) {
        return;
    }
    let shm = h_.shm.as_ref().unwrap();
    // Clamp to the framebuffer.
    let x0 = x.clamp(0, width as i32) as usize;
    let y0 = y.clamp(0, height as i32) as usize;
    let x1 = (x + w).clamp(0, width as i32) as usize;
    let y1 = (y + h).clamp(0, height as i32) as usize;
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let stride = stride as usize;
    for row in y0..y1 {
        let off = row * stride + x0 * 4;
        unsafe { ptr::copy_nonoverlapping(data.add(off), shm.ptr.add(off), (x1 - x0) * 4) };
    }
    h_.send(&FromHelper::Dirty { x: x0 as i32, y: y0 as i32, w: (x1 - x0) as i32, h: (y1 - y0) as i32 });
}

unsafe extern "C" fn cb_pointer_new(user: *mut c_void, id: u64, bgra: *const u8, w: u32, h: u32, hot_x: u32, hot_y: u32) {
    let h_ = unsafe { helper(user) };
    let bytes = unsafe { std::slice::from_raw_parts(bgra, w as usize * h as usize * 4) };
    let data = base64::engine::general_purpose::STANDARD.encode(bytes);
    h_.send(&FromHelper::Cursor { id, width: w, height: h, hot_x, hot_y, data });
}

unsafe extern "C" fn cb_pointer_free(user: *mut c_void, id: u64) {
    unsafe { helper(user) }.send(&FromHelper::CursorFree { id });
}

unsafe extern "C" fn cb_pointer_set(user: *mut c_void, id: u64) {
    unsafe { helper(user) }.send(&FromHelper::CursorSet { id });
}

unsafe extern "C" fn cb_verify_cert(
    user: *mut c_void,
    host: *const c_char,
    port: u16,
    common_name: *const c_char,
    subject: *const c_char,
    issuer: *const c_char,
    fingerprint: *const c_char,
    changed: c_int,
    old_fingerprint: *const c_char,
    flags: u32,
) -> u32 {
    let h_ = unsafe { helper(user) };
    unsafe {
        h_.send(&FromHelper::Cert {
            host: native::from_c(host),
            port,
            common_name: native::from_c(common_name),
            subject: native::from_c(subject),
            issuer: native::from_c(issuer),
            fingerprint: native::from_c(fingerprint),
            changed: changed != 0,
            old_fingerprint: native::from_c(old_fingerprint),
            // FreeRDP's VERIFY_CERT_FLAG_MISMATCH and _GATEWAY.
            mismatch: flags & 0x80 != 0,
            gateway: flags & 0x20 != 0,
        });
    }
    loop {
        match h_.replies.recv() {
            Ok(Reply::Cert(accept)) => return accept,
            Ok(Reply::Auth { .. }) => continue,
            Ok(Reply::Cancel) | Err(_) => return 0,
        }
    }
}

fn copy_out(s: &str, buf: *mut c_char, len: usize) {
    if len == 0 {
        return;
    }
    let bytes = s.as_bytes();
    let n = bytes.len().min(len - 1);
    unsafe {
        ptr::copy_nonoverlapping(bytes.as_ptr() as *const c_char, buf, n);
        *buf.add(n) = 0;
    }
}

unsafe extern "C" fn cb_authenticate(
    user: *mut c_void,
    reason: c_int,
    username: *const c_char,
    domain: *const c_char,
    user_out: *mut c_char,
    user_len: usize,
    pass_out: *mut c_char,
    pass_len: usize,
    dom_out: *mut c_char,
    dom_len: usize,
) -> c_int {
    let h_ = unsafe { helper(user) };
    unsafe { h_.send(&FromHelper::Auth { reason, username: native::from_c(username), domain: native::from_c(domain) }) };
    loop {
        match h_.replies.recv() {
            Ok(Reply::Auth { ok: true, username, password, domain }) => {
                copy_out(&username, user_out, user_len);
                copy_out(&password, pass_out, pass_len);
                copy_out(&domain, dom_out, dom_len);
                return 1;
            }
            Ok(Reply::Cert(_)) => continue,
            Ok(Reply::Auth { ok: false, .. }) | Ok(Reply::Cancel) | Err(_) => return 0,
        }
    }
}

unsafe extern "C" fn cb_poll(user: *mut c_void) {
    let h_ = unsafe { helper(user) };
    let pc = h_.pc();
    let pending: Vec<ToHelper> = h_.shared.queue.lock().unwrap().drain(..).collect();
    for msg in pending {
        unsafe {
            match msg {
                ToHelper::Key { code, down, repeat } => native::pr_key(pc, down as c_int, repeat as c_int, code as u32),
                ToHelper::SyncLocks { flags } => native::pr_sync_locks(pc, flags),
                ToHelper::Mouse { flags, x, y, ext: false } => native::pr_mouse(pc, flags, x, y),
                ToHelper::Mouse { flags, x, y, ext: true } => native::pr_mouse_ext(pc, flags, x, y),
                ToHelper::LayOut { displays } => {
                    let displays = for_native(&displays);
                    native::pr_lay_out(pc, displays.as_ptr(), displays.len())
                }
                ToHelper::Clipboard { text, png, files } => {
                    let text = text.map(|t| native::cstr(&t));
                    let count = files.as_deref().map_or(0, count_uris);
                    let files = files.map(|f| native::cstr(&f));
                    let png = png.and_then(|p| base64::engine::general_purpose::STANDARD.decode(p).ok()).unwrap_or_default();
                    eprintln!(
                        "plainrdp: offering the local clipboard:{}{}{}",
                        if text.is_some() { " text" } else { "" },
                        if png.is_empty() { String::new() } else { format!(" picture ({} bytes of PNG)", png.len()) },
                        if count > 0 { format!(" {count} file(s)") } else { String::new() }
                    );
                    let text_ptr = text.as_ref().map_or(ptr::null(), |t| t.as_ptr());
                    let files_ptr = files.as_ref().map_or(ptr::null(), |f| f.as_ptr());
                    native::pr_set_local_clipboard(pc, text_ptr, png.as_ptr(), png.len(), files_ptr);
                }
                ToHelper::TypeText { text, enter, check } => {
                    let c = native::cstr(&text);
                    let later = check.map_or(0, |t| native::pr_untypable(pc, native::cstr(&t).as_ptr()));
                    let refused =
                        if later > 0 { later + native::pr_untypable(pc, c.as_ptr()) } else { native::pr_type_text(pc, c.as_ptr(), enter as c_int) };
                    // Counts only: this is often a password.
                    let how = if native::pr_unicode_input(pc) != 0 { "Unicode key events" } else { "US-layout scan codes" };
                    let n = text.chars().count();
                    if refused > 0 {
                        eprintln!("plainrdp: didn't type {n} characters: {refused} can't be typed as {how}");
                        h_.send(&FromHelper::TypeRefused { count: refused });
                    } else {
                        eprintln!("plainrdp: typed {n} characters as {how}");
                    }
                }
                ToHelper::Disconnect => native::pr_stop(pc),
                ToHelper::Start { .. } | ToHelper::CertReply { .. } | ToHelper::AuthReply { .. } => {}
            }
        }
    }
}

unsafe extern "C" fn cb_remote_clipboard(user: *mut c_void, text: *const c_char, png: *const u8, png_len: usize) {
    let h_ = unsafe { helper(user) };
    let text = (!text.is_null()).then(|| unsafe { native::from_c(text) });
    let png = (!png.is_null() && png_len > 0).then(|| {
        let bytes = unsafe { std::slice::from_raw_parts(png, png_len) };
        base64::engine::general_purpose::STANDARD.encode(bytes)
    });
    eprintln!(
        "plainrdp: remote copy:{}{}",
        text.as_ref().map_or(String::new(), |t| format!(" text ({} bytes)", t.len())),
        if png.is_some() { format!(" picture ({png_len} bytes of PNG)") } else { String::new() }
    );
    h_.send(&FromHelper::RemoteClipboard { text, png });
}

unsafe extern "C" fn cb_remote_files(user: *mut c_void, uris: *const c_char) {
    let h_ = unsafe { helper(user) };
    let uris = unsafe { native::from_c(uris) };
    // Counts only: names can be private.
    eprintln!("plainrdp: remote copy: {} file(s)", count_uris(&uris));
    h_.send(&FromHelper::RemoteFiles { uris });
}

/// How many URIs a text/uri-list holds.
fn count_uris(list: &str) -> usize {
    list.lines().filter(|l| !l.trim().is_empty() && !l.starts_with('#')).count()
}

unsafe extern "C" fn cb_connected(user: *mut c_void) {
    unsafe { helper(user) }.send(&FromHelper::Connected);
}

fn for_native(displays: &[Display]) -> Vec<native::PrDisplay> {
    displays.iter().map(native::PrDisplay::from).collect()
}

/// Reads app messages after Start: replies go to the waiting callback,
/// everything else is queued for the session thread, which is woken.
fn spawn_reader(mut stdin: BufReader<std::io::Stdin>, shared: Arc<Shared>, replies: Sender<Reply>) {
    std::thread::spawn(move || {
        let push = |msg: ToHelper| {
            shared.queue.lock().unwrap().push_back(msg);
            let pc = shared.pc.load(Ordering::Acquire);
            if !pc.is_null() {
                unsafe { native::pr_wake(pc) };
            }
        };
        let mut line = String::new();
        loop {
            line.clear();
            match stdin.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            match serde_json::from_str::<ToHelper>(&line) {
                Ok(ToHelper::CertReply { accept }) => {
                    let _ = replies.send(Reply::Cert(accept));
                }
                Ok(ToHelper::AuthReply { ok, username, password, domain }) => {
                    let _ = replies.send(Reply::Auth { ok, username, password, domain });
                }
                Ok(ToHelper::Disconnect) => {
                    let _ = replies.send(Reply::Cancel);
                    push(ToHelper::Disconnect);
                }
                Ok(msg) => push(msg),
                Err(e) => eprintln!("plainrdp: bad message from app: {e}"),
            }
        }
        // The app closed our stdin (or quit): end the session.
        let _ = replies.send(Reply::Cancel);
        push(ToHelper::Disconnect);
    });
}

/// Ends the session cleanly on SIGTERM, SIGINT or SIGHUP (logging out,
/// or the app's process group being stopped), so FreeRDP gets to unmount
/// its folder of copied files. Call before any other thread starts: they
/// inherit the blocked signals, which only this thread waits for.
fn stop_on_signals(shared: Arc<Shared>) {
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        for sig in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            libc::sigaddset(&mut set, sig);
        }
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, ptr::null_mut());
        std::thread::spawn(move || {
            let mut sig = 0;
            if libc::sigwait(&set, &mut sig) != 0 {
                return;
            }
            eprintln!("plainrdp: ending the session (signal {sig})");
            let pc = shared.pc.load(Ordering::Acquire);
            if pc.is_null() {
                // Not connecting yet: nothing to clean up.
                std::process::exit(0);
            }
            native::pr_stop(pc);
        });
    }
}

pub fn main() -> ! {
    // Keep stdout for the protocol and send everything else written to
    // stdout (FreeRDP's log) to stderr, i.e. the session log.
    let out = unsafe {
        let fd = libc::dup(1);
        libc::dup2(2, 1);
        File::from_raw_fd(fd)
    };

    let mut stdin = BufReader::new(std::io::stdin());
    let mut first = String::new();
    let (args, displays) = match stdin.read_line(&mut first).ok().and_then(|_| serde_json::from_str::<ToHelper>(&first).ok()) {
        Some(ToHelper::Start { args, displays }) => (args, displays),
        _ => {
            eprintln!("plainrdp: expected a Start message");
            std::process::exit(2);
        }
    };

    let shared = Arc::new(Shared { pc: AtomicPtr::new(ptr::null_mut()), queue: Mutex::new(VecDeque::new()) });
    stop_on_signals(shared.clone());
    let (reply_tx, reply_rx) = mpsc::channel();
    let mut helper = Box::new(Helper {
        out: Mutex::new(out),
        gone: AtomicBool::new(false),
        shared: shared.clone(),
        replies: reply_rx,
        shm: None,
        shm_names: Vec::new(),
        shm_count: 0,
    });

    let callbacks = PrCallbacks {
        user: &mut *helper as *mut Helper as *mut c_void,
        frame: Some(cb_frame),
        pointer_new: Some(cb_pointer_new),
        pointer_free: Some(cb_pointer_free),
        pointer_set: Some(cb_pointer_set),
        verify_cert: Some(cb_verify_cert),
        authenticate: Some(cb_authenticate),
        poll: Some(cb_poll),
        remote_clipboard: Some(cb_remote_clipboard),
        remote_files: Some(cb_remote_files),
        connected: Some(cb_connected),
    };

    let cargs: Vec<CString> = std::iter::once("plainrdp".to_string()).chain(args).map(|a| native::cstr(&a)).collect();
    let mut argv: Vec<*mut c_char> = cargs.iter().map(|c| c.as_ptr() as *mut c_char).collect();
    let pc = unsafe { native::pr_new(argv.len() as c_int, argv.as_mut_ptr(), &callbacks) };
    drop(argv);
    drop(cargs); // holds the password; FreeRDP has its own copy now
    if pc.is_null() {
        helper.send(&FromHelper::BadArgs);
        std::process::exit(2);
    }
    if displays.len() > 1 {
        let displays = for_native(&displays);
        if unsafe { native::pr_start_on(pc, displays.as_ptr(), displays.len()) } == 0 {
            eprintln!("plainrdp: FreeRDP refused these displays");
        }
    }
    shared.pc.store(pc, Ordering::Release);
    // FreeRDP knows its name (which its folders carry) once pc is made.
    sweep_clipboard_folders();
    spawn_reader(stdin, shared.clone(), reply_tx);
    // Anything queued before pc was set (e.g. an early resize) gets handled.
    unsafe { native::pr_wake(pc) };

    let code = unsafe { native::pr_run(pc) };
    let info = unsafe { native::pr_error_info(pc) };
    let error = if code == 0 { String::new() } else { unsafe { native::from_c(native::pr_error_name(code)) } };
    let error = if error.is_empty() && code != 0 { format!("error 0x{code:08X}") } else { error };
    let info = if info == 0 { String::new() } else { unsafe { native::from_c(native::pr_error_info_name(info)) } };
    eprintln!("plainrdp: session ended: error={error:?} info={info:?}");
    helper.send(&FromHelper::Ended { error, info });
    unsafe { native::pr_free(pc) };
    helper.cleanup();
    std::process::exit(0);
}
