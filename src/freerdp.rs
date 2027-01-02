//! Turning a profile into a FreeRDP session and making sense of how it ended.
//!
//! The client is started as `<client> /args-from:stdin` and every option,
//! including the password, is written to its stdin, so nothing sensitive
//! shows up in the process list.

use std::cell::RefCell;
use std::ffi::OsStr;
use std::path::PathBuf;
use std::rc::Rc;

use gtk::{gio, glib};

use crate::profile::{Audio, CertPolicy, Client, Network, Profile, ScreenMode};

/// The SDL client is native on Wayland and shows certificate and credential
/// prompts in its own dialogs. Its hotkeys use Right Shift (e.g. Right
/// Shift+Enter leaves full screen) and it has no connection bar.
const SDL: &[&str] = &["sdl-freerdp3", "sdl-freerdp"];
/// The X11 client runs through XWayland. It has the mstsc-style connection
/// bar (/floatbar) and Ctrl+Alt hotkeys.
const X11: &[&str] = &["xfreerdp3", "xfreerdp"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Sdl,
    X11,
    /// PlainRDP's own helper, drawing into a tab.
    Embedded,
}

impl Kind {
    pub fn leave_fullscreen_keys(self) -> &'static str {
        match self {
            Kind::Sdl => "Right Shift+Enter",
            Kind::X11 | Kind::Embedded => "Ctrl+Alt+Enter",
        }
    }
}

/// Which client a profile will use: an explicit choice, or for Automatic,
/// X11 when the connection bar is wanted (SDL can't show it) and SDL
/// otherwise, falling back to whichever is installed.
pub fn resolve_client(p: &Profile) -> Result<(PathBuf, Kind), String> {
    let wants_bar = p.connection_bar && p.screen != ScreenMode::Window;
    let order: &[Kind] = match p.client {
        Client::Sdl => &[Kind::Sdl],
        Client::X11 => &[Kind::X11],
        Client::Auto if wants_bar => &[Kind::X11, Kind::Sdl],
        Client::Auto => &[Kind::Sdl, Kind::X11],
    };
    let mut found_old = false;
    let found = order.iter().find_map(|&kind| {
        let names = if kind == Kind::Sdl { SDL } else { X11 };
        names.iter().find_map(|name| {
            let path = glib::find_program_in_path(name)?;
            // The unsuffixed names may be FreeRDP 2, which can't read
            // arguments from stdin.
            if !name.ends_with('3') && !is_freerdp3(&path) {
                found_old = true;
                return None;
            }
            Some((path, kind))
        })
    });
    if found.is_none() && found_old {
        return Err("PlainRDP needs FreeRDP 3, but only an older version is installed. Install it with “sudo apt install freerdp3-sdl freerdp3-x11”.".into());
    }
    found.ok_or_else(|| match p.client {
            Client::X11 => "The X11 FreeRDP client isn't installed. Install it with “sudo apt install freerdp3-x11”.".into(),
            Client::Sdl => "The SDL FreeRDP client isn't installed. Install it with “sudo apt install freerdp3-sdl”.".into(),
            Client::Auto => "FreeRDP isn't installed. Install it with “sudo apt install freerdp3-sdl freerdp3-x11”.".into(),
        })
}

/// Whether the client at `path` reports a FreeRDP 3 (or later) version.
fn is_freerdp3(path: &std::path::Path) -> bool {
    let Ok(out) = std::process::Command::new(path).arg("--version").stdin(std::process::Stdio::null()).output() else {
        return false;
    };
    let text = String::from_utf8_lossy(&out.stdout);
    major_version(&text).is_some_and(|major| major >= 3)
}

/// Parses the major version from FreeRDP's `--version` output, e.g.
/// "This is FreeRDP version 3.10.3 (…)".
fn major_version(text: &str) -> Option<u32> {
    let rest = &text[text.find("version ")? + "version ".len()..];
    rest.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
}

/// Builds the FreeRDP arguments for the given client. `auto_size` is used
/// for windowed sessions that don't specify a size.
pub fn build_args(
    p: &Profile,
    kind: Kind,
    password: Option<&str>,
    auto_size: (u32, u32),
) -> Result<Vec<String>, String> {
    let mut args = vec![format!("/v:{}", p.host.trim()), format!("/t:{}", p.name)];

    if !p.username.is_empty() {
        args.push(format!("/u:{}", p.username));
    }
    if !p.domain.is_empty() {
        args.push(format!("/d:{}", p.domain));
    }
    if let Some(pw) = password {
        args.push(format!("/p:{pw}"));
    }

    match p.screen {
        // A tab is sized like a window, whatever the mode.
        _ if kind == Kind::Embedded => {
            let (w, h) = p.size.unwrap_or(auto_size);
            args.push(format!("/size:{}x{}", w.max(200) & !1, h.max(200)));
        }
        ScreenMode::Window => {
            let (w, h) = p.size.unwrap_or(auto_size);
            args.push(format!("/size:{w}x{h}"));
        }
        ScreenMode::Fullscreen => args.push("/f".into()),
        ScreenMode::AllMonitors => {
            args.push("/f".into());
            args.push("/multimon".into());
        }
    }
    // SDL sends its multi-monitor layout through the resize channel too early
    // after a GNOME Remote Desktop login handover, and the server ends the
    // session ("monitor layout PDU before ... capabilities"). Without
    // dynamic resolution it doesn't send it.
    let sdl_multimon = kind == Kind::Sdl && p.screen == ScreenMode::AllMonitors;
    // A tab of a fixed size keeps it.
    let fixed_tab = kind == Kind::Embedded && p.size.is_some();
    if p.dynamic_resolution && !sdl_multimon && !fixed_tab {
        args.push("+dynamic-resolution".into());
    }
    if p.connection_bar && kind == Kind::X11 {
        // Pinned and visible in full screen, like mstsc's connection bar.
        args.push("/floatbar:sticky:on,default:visible,show:fullscreen".into());
    }
    args.push(format!("/bpp:{}", p.color_depth));

    args.push(if p.clipboard { "+clipboard" } else { "-clipboard" }.into());
    args.push(
        match p.audio {
            Audio::Local => "/sound",
            Audio::Remote => "/audio-mode:server",
            Audio::Off => "/audio-mode:none",
        }
        .into(),
    );
    if p.microphone {
        args.push("/microphone".into());
    }
    if p.share_home {
        args.push(format!("/drive:Home,{}", glib::home_dir().display()));
    }
    if p.printers {
        args.push("/printer".into());
    }
    if p.smartcards {
        args.push("/smartcard".into());
    }

    // With no gateway user given, FreeRDP reuses the session credentials.
    if !p.gateway.trim().is_empty() {
        args.push(format!("/gateway:g:{}", p.gateway.trim()));
    }
    args.push(
        match p.network {
            Network::Auto => "/network:auto",
            Network::Lan => "/network:lan",
            Network::Broadband => "/network:broadband",
            Network::Modem => "/network:modem",
        }
        .into(),
    );
    match p.certificates {
        // xfreerdp asks on the terminal, which a desktop launch doesn't have.
        // Trust-on-first-use still refuses a certificate that has changed.
        CertPolicy::Ask if kind == Kind::X11 => args.push("/cert:tofu".into()),
        // SDL and the embedded helper ask in a dialog.
        CertPolicy::Ask => {}
        CertPolicy::TrustFirstUse => args.push("/cert:tofu".into()),
        CertPolicy::Ignore => args.push("/cert:ignore".into()),
    }
    args.push("+auto-reconnect".into());

    let extra = shlex::split(&p.extra_args)
        .ok_or_else(|| "The extra FreeRDP arguments have an unmatched quote.".to_string())?;
    // GNOME Remote Desktop refuses clients that don't offer the graphics
    // pipeline, and FreeRDP 3.33.1 (unlike 3.32.2) didn't offer it unless
    // asked. Ask at every colour depth. Extra arguments that set gfx itself
    // win; its tuning options (e.g. -gfx-small-cache) don't count.
    let gfx_in_extra = extra.iter().any(|a| {
        let name = a.trim_start_matches(['/', '+', '-']);
        name.len() < a.len() && (name == "gfx" || name.starts_with("gfx:"))
    });
    if !gfx_in_extra {
        let h264 = kind == Kind::Embedded && crate::rdp::has_h264();
        args.push(gfx_arg(h264).into());
    }
    args.extend(extra);

    if let Some(bad) = args.iter().find(|a| a.contains('\n')) {
        let shown = if bad.starts_with("/p:") { "The password" } else { bad.as_str() };
        return Err(format!("{shown} can't contain a line break."));
    }
    Ok(args)
}

/// The graphics pipeline option to pass by default. FreeRDP rejects the codec
/// names if it was built without H.264, and only offers H.264 to current
/// servers when both are named.
fn gfx_arg(h264: bool) -> &'static str {
    if h264 { "/gfx:AVC444,AVC420" } else { "/gfx" }
}

/// How a session ended, in terms the UI can act on.
#[derive(Clone, Debug)]
pub enum Ending {
    /// Closed normally; nothing to say.
    Normal,
    /// Ended for an ordinary reason worth mentioning in a toast.
    Notice(String),
    Error {
        title: String,
        message: String,
        /// The credentials were rejected; offer to re-enter the password.
        auth: bool,
    },
}

/// The log is in the session's log file, which Show Log opens.
fn error(title: &str, message: String, auth: bool, _log: &str) -> Ending {
    Ending::Error { title: title.into(), message, auth }
}

/// How the FreeRDP process ended.
#[derive(Clone, Copy, Debug)]
pub enum Exit {
    Code(i32),
    /// Killed by a signal we didn't send, i.e. it crashed or was killed.
    Signal(i32),
    /// We stopped it (Disconnect).
    Stopped,
    /// Its exit status couldn't be found out.
    Unknown,
}

fn signal_name(sig: i32) -> String {
    match sig {
        4 => "SIGILL".into(),
        6 => "SIGABRT".into(),
        7 => "SIGBUS".into(),
        8 => "SIGFPE".into(),
        9 => "SIGKILL".into(),
        11 => "SIGSEGV".into(),
        13 => "SIGPIPE".into(),
        15 => "SIGTERM".into(),
        n => format!("signal {n}"),
    }
}

/// Maps FreeRDP's exit status (codes are shared by the SDL and X11
/// clients) to an Ending.
pub fn classify(exit: Exit, log: &str, host: &str) -> Ending {
    let code = match exit {
        Exit::Code(code) => code,
        Exit::Stopped => return Ending::Normal,
        Exit::Unknown => {
            return error("Connection Failed", "The FreeRDP client stopped for an unknown reason.".into(), false, log);
        }
        Exit::Signal(sig) => {
            return error(
                "FreeRDP Crashed",
                format!("The FreeRDP client stopped unexpectedly ({}).", signal_name(sig)),
                false,
                log,
            );
        }
    };
    let auth_in_log = ["ERRCONNECT_LOGON_FAILURE", "ERRCONNECT_WRONG_PASSWORD", "ERRCONNECT_AUTHENTICATION_FAILED", "STATUS_LOGON_FAILURE"]
        .iter()
        .any(|m| log.contains(m));

    let notice = |s: &str| Ending::Notice(s.to_string());
    // From FreeRDP 3.35.1, 12 is a shutdown in the SDL client but still a
    // sign-out in the X11 one, which has no codes for the newer reasons (255).
    // The log names the reason in both.
    if matches!(code, 12 | 13 | 255) {
        if let Some(text) = server_going_away(last_errinfo(log)) {
            return notice(text);
        }
    }
    match code {
        0 | 11 | 145 => Ending::Normal,
        1 => notice("The remote computer ended the session"),
        2 | 12 => notice("Signed out of the remote computer"),
        3 => notice("Disconnected after being idle"),
        13 => notice("The remote computer is restarting"),
        4 => notice("Disconnected: sign-in took too long"),
        5 => notice("Disconnected: the session was opened from somewhere else"),
        7 => error("Connection Refused", format!("{host} didn't allow the connection."), false, log),
        9 | 144 => error("Access Denied", "This account doesn't have permission to sign in remotely.".into(), false, log),
        10 => error("Sign-in Required", "The remote computer asked for your password again.".into(), true, log),
        132 | 134 | 154 | 159 => error("Sign-in Failed", "The username or password is incorrect.".into(), true, log),
        135 => error("Account Locked", "This account has been locked out.".into(), false, log),
        151 => error("Account Disabled", "This account has been disabled.".into(), false, log),
        157 => error("Account Expired", "This account has expired.".into(), false, log),
        148 | 149 | 152 => error("Password Expired", "The password has expired and must be changed before signing in.".into(), false, log),
        155 | 156 | 158 => error("Access Denied", "This account isn't allowed to sign in to this computer.".into(), false, log),
        150 => error("Couldn't Sign In", "The Kerberos server couldn't be reached.".into(), false, log),
        139 | 140 => error("Computer Not Found", format!("Couldn't find a computer named “{host}”. Check the name and your network connection."), false, log),
        131 | 141 | 147 => error(
            "Couldn't Connect",
            format!("{host} didn't respond. Make sure it's turned on, Remote Desktop is enabled, and the address is correct."),
            false,
            log,
        ),
        143 => error("Secure Connection Failed", format!("Couldn't set up an encrypted connection to {host}."), false, log),
        _ if auth_in_log => error("Sign-in Failed", "The username or password is incorrect.".into(), true, log),
        _ => error("Connection Failed", format!("FreeRDP stopped with exit code {code}."), false, log),
    }
}

/// The last disconnect reason named in a client's log, e.g.
/// "ERRINFO_LOGOFF_BY_USER". Earlier ones may be from before a reconnect.
fn last_errinfo(log: &str) -> &str {
    let Some(start) = log.rfind("ERRINFO_") else { return "" };
    let name = &log[start..];
    let end = name.find(|c: char| !c.is_ascii_alphanumeric() && c != '_').unwrap_or(name.len());
    &name[..end]
}

/// What to say for the disconnect reasons FreeRDP 3.35 added.
fn server_going_away(reason: &str) -> Option<&'static str> {
    match reason {
        "ERRINFO_SERVER_SHUTDOWN" => Some("The remote computer is shutting down"),
        "ERRINFO_SERVER_REBOOT" => Some("The remote computer is restarting"),
        "ERRINFO_IDLE_SESSION_LIMIT" => Some("Disconnected after being idle"),
        _ => None,
    }
}

/// Maps how an embedded session ended to an Ending. `error_name` is FreeRDP's last error (e.g.
/// "ERRCONNECT_LOGON_FAILURE"), `info_name` the server's disconnect reason
/// (e.g. "ERRINFO_LOGOFF_BY_USER"), `log` the session log,
/// and `connected` whether it had connected before it ended.
pub fn classify_names(error_name: &str, info_name: &str, log: &str, host: &str, connected: bool) -> Ending {
    let has = |needles: &[&str]| needles.iter().any(|n| error_name.contains(n));
    let notice = |s: &str| Ending::Notice(s.to_string());
    let err = |title: &str, message: String, auth: bool| error(title, message, auth, log);

    if has(&["LOGON_TYPE_NOT_GRANTED"]) {
        return err("Access Denied", "This account isn't allowed to sign in to this computer.".into(), false);
    }
    if has(&["LOGON_FAILURE", "WRONG_PASSWORD", "AUTHENTICATION_FAILED"])
        || (error_name.is_empty() && log.contains("STATUS_LOGON_FAILURE"))
    {
        return err("Sign-in Failed", "The username or password is incorrect.".into(), true);
    }
    if has(&["ACCOUNT_LOCKED_OUT"]) {
        return err("Account Locked", "This account has been locked out.".into(), false);
    }
    if has(&["ACCOUNT_DISABLED"]) {
        return err("Account Disabled", "This account has been disabled.".into(), false);
    }
    if has(&["ACCOUNT_EXPIRED"]) {
        return err("Account Expired", "This account has expired.".into(), false);
    }
    if has(&["PASSWORD_EXPIRED", "PASSWORD_MUST_CHANGE", "PASSWORD_CERTAINLY_EXPIRED"]) {
        return err("Password Expired", "The password has expired and must be changed before signing in.".into(), false);
    }
    if has(&["ACCOUNT_RESTRICTION", "INSUFFICIENT_PRIVILEGES", "ACCESS_DENIED"]) {
        return err("Access Denied", "This account doesn't have permission to sign in remotely.".into(), false);
    }
    if has(&["DNS_NAME_NOT_FOUND", "DNS_ERROR"]) {
        return err(
            "Computer Not Found",
            format!("Couldn't find a computer named “{host}”. Check the name and your network connection."),
            false,
        );
    }
    if has(&["TLS_CONNECT_FAILED", "SECURITY_NEGO_CONNECT_FAILED"]) {
        return err("Secure Connection Failed", format!("Couldn't set up an encrypted connection to {host}."), false);
    }
    if has(&["CONNECT_TRANSPORT_FAILED", "CONNECT_FAILED", "CONNECT_CANCELLED_BY_SERVER", "POST_CONNECT_FAILED_NO_SERVER", "CONNECT_TIMEOUT"]) {
        if connected {
            return err(
                "Connection Lost",
                format!("The connection to {host} dropped. Check your network, and that the computer is still turned on."),
                false,
            );
        }
        return err(
            "Couldn't Connect",
            format!("{host} didn't respond. Make sure it's turned on, Remote Desktop is enabled, and the address is correct."),
            false,
        );
    }
    if has(&["CONNECT_CANCELLED"]) {
        return Ending::Normal;
    }
    if has(&["KDC_UNREACHABLE"]) {
        return err("Couldn't Sign In", "The Kerberos server couldn't be reached.".into(), false);
    }

    // No local error: look at why the server ended the session.
    // FreeRDP usually gives the reason as its own error, and has cleared the
    // other by the time the session is over.
    let reason_is_error = error_name.starts_with("ERRINFO_");
    let info_name = if reason_is_error { error_name } else { info_name };
    let info = |needles: &[&str]| needles.iter().any(|n| info_name.contains(n));
    if reason_is_error || error_name.is_empty() || error_name.contains("SUCCESS") {
        if info(&["LOGOFF_BY_USER", "RPC_INITIATED_LOGOFF"]) {
            return notice("Signed out of the remote computer");
        }
        if info_name.is_empty() || info(&["ERRINFO_SUCCESS", "ERRINFO_NONE", "RPC_INITIATED_DISCONNECT_BY_USER"]) {
            return Ending::Normal;
        }
        if let Some(text) = server_going_away(info_name) {
            return notice(text);
        }
        if info(&["IDLE_TIMEOUT"]) {
            return notice("Disconnected after being idle");
        }
        if info(&["LOGON_TIMEOUT"]) {
            return notice("Disconnected: sign-in took too long");
        }
        if info(&["DISCONNECTED_BY_OTHER_CONNECTION"]) {
            return notice("Disconnected: the session was opened from somewhere else");
        }
        if info(&["RPC_INITIATED_DISCONNECT"]) {
            return notice("The remote computer ended the session");
        }
        if info(&["SERVER_DENIED_CONNECTION"]) {
            return err("Connection Refused", format!("{host} didn't allow the connection."), false);
        }
        if info(&["FRESH_CREDENTIALS_REQUIRED"]) {
            return err("Sign-in Required", "The remote computer asked for your password again.".into(), true);
        }
        if !reason_is_error {
            return notice(&format!("The session ended ({info_name})"));
        }
    }
    err("Connection Failed", format!("FreeRDP reported {error_name}."), false)
}

/// Where the output of the last session for a connection is kept.
pub fn log_path(name: &str) -> PathBuf {
    let safe: String = name
        .chars()
        .map(|c| if c.is_alphanumeric() || "-_. ".contains(c) { c } else { '_' })
        .collect();
    glib::user_cache_dir()
        .join("plainrdp")
        .join(format!("{}.log", safe.trim_start_matches('.')))
}

fn save_log(name: &str, client: &std::path::Path, args: &[String], exit: Exit, log: &str) {
    let path = log_path(name);
    let shown: Vec<String> = args.iter().map(|a| redact(a)).collect();
    let text = format!(
        "client: {}\narguments: {}\nexit: {exit:?}\n\n{log}",
        client.display(),
        shown.join(" ")
    );
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(e) = write_private(&path, text.as_bytes()) {
        eprintln!("couldn't write {}: {e}", path.display());
    }
}

/// Writes a file only the user can read.
fn write_private(path: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
    // An older log may have been created with wider permissions.
    file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    file.write_all(data)
}

/// Hides passwords and other secrets in an argument before it's logged.
fn redact(arg: &str) -> String {
    const HIDDEN: &str = "********";
    let Some((option, value)) = arg.split_once(':') else { return arg.to_string() };
    match option.to_ascii_lowercase().as_str() {
        "/p" | "/gp" | "/pth" | "/gat" | "/password" => format!("{option}:{HIDDEN}"),
        // Comma-separated sub-options, e.g. /gateway:g:host,u:bob,p:secret
        "/gateway" | "/g" => {
            let parts: Vec<String> = value
                .split(',')
                .map(|part| match part.split_once(':') {
                    Some((k, _)) if ["p", "password", "access-token", "bearer"].contains(&k.to_ascii_lowercase().as_str()) => {
                        format!("{k}:{HIDDEN}")
                    }
                    _ => part.to_string(),
                })
                .collect();
            format!("{option}:{}", parts.join(","))
        }
        // Proxy URLs can carry credentials: scheme://user:pass@host
        "/proxy" => match value.rsplit_once('@') {
            Some((_, host)) => {
                let scheme = value.find("://").map(|i| &value[..i + 3]).unwrap_or("");
                format!("{option}:{scheme}{HIDDEN}@{host}")
            }
            None => arg.to_string(),
        },
        _ => arg.to_string(),
    }
}

/// A running FreeRDP session.
#[derive(Clone)]
pub struct Session {
    process: gio::Subprocess,
    stopping: Rc<std::cell::Cell<bool>>,
    id: u64,
}

thread_local! {
    static NEXT_ID: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

impl Session {
    pub fn start(
        name: &str,
        client: PathBuf,
        args: &[String],
        host: String,
        on_end: impl FnOnce(u64, Ending) + 'static,
    ) -> Result<Session, String> {
        let id = NEXT_ID.with(|n| {
            n.set(n.get() + 1);
            n.get()
        });
        let argv = [client.as_os_str(), OsStr::new("/args-from:stdin")];
        let process = gio::Subprocess::newv(
            &argv,
            gio::SubprocessFlags::STDIN_PIPE
                | gio::SubprocessFlags::STDOUT_PIPE
                | gio::SubprocessFlags::STDERR_MERGE,
        )
        .map_err(|e| format!("Couldn't start FreeRDP: {e}"))?;

        let input = glib::Bytes::from_owned(args.join("\n") + "\n");
        let on_end = Rc::new(RefCell::new(Some(on_end)));
        let stopping = Rc::new(std::cell::Cell::new(false));
        let (proc, stopped, name, args) = (process.clone(), stopping.clone(), name.to_string(), args.to_vec());
        let finish = move |proc: &gio::Subprocess, log: String| {
            // FreeRDP may catch SIGTERM and exit with a code, so a requested
            // disconnect counts whatever the status.
            let exit = if stopped.get() {
                Exit::Stopped
            } else if proc.has_exited() {
                Exit::Code(proc.exit_status())
            } else if proc.has_signaled() {
                Exit::Signal(proc.term_sig())
            } else {
                Exit::Unknown
            };
            save_log(&name, &client, &args, exit, &log);
            if let Some(f) = on_end.borrow_mut().take() {
                f(id, classify(exit, &log, &host));
            }
        };
        process.communicate_async(Some(&input), gio::Cancellable::NONE, move |result| match result {
            Ok((out, _)) => {
                let log = out.map(|o| String::from_utf8_lossy(&o).into_owned()).unwrap_or_default();
                finish(&proc, log);
            }
            // E.g. FreeRDP exited before reading all its arguments. The
            // output is lost, but wait for the process to learn its status.
            Err(e) => {
                let log = format!("Couldn't talk to FreeRDP: {e}");
                let waited = proc.clone();
                proc.wait_async(gio::Cancellable::NONE, move |_| finish(&waited, log));
            }
        });
        Ok(Session { process, stopping, id })
    }

    /// Stays the same for the session's lifetime, unlike its map key, which
    /// changes when the connection is renamed.
    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn disconnect(&self) {
        self.stopping.set(true);
        self.process.send_signal(15);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_embedded_arguments() {
        let p = Profile { host: "pc".into(), screen: ScreenMode::AllMonitors, connection_bar: true, ..Default::default() };
        let args = build_args(&p, Kind::Embedded, None, (1281, 801)).unwrap();
        assert!(args.contains(&"/size:1280x801".to_string()), "{args:?}");
        assert!(args.contains(&"+dynamic-resolution".to_string()));
        assert!(!args.iter().any(|a| a == "/f" || a == "/multimon" || a.starts_with("/floatbar") || a.starts_with("/cert")));
        let fixed = Profile { size: Some((1024, 768)), ..p };
        let args = build_args(&fixed, Kind::Embedded, None, (1, 1)).unwrap();
        assert!(args.contains(&"/size:1024x768".to_string()));
        assert!(!args.contains(&"+dynamic-resolution".to_string()));
    }

    #[test]
    fn classifies_embedded_endings() {
        let c = |e: &str, i: &str| classify_names(e, i, "", "h", false);
        assert!(matches!(c("ERRCONNECT_LOGON_FAILURE", ""), Ending::Error { auth: true, .. }));
        assert!(matches!(c("ERRCONNECT_DNS_NAME_NOT_FOUND", ""), Ending::Error { ref title, .. } if title == "Computer Not Found"));
        assert!(matches!(c("ERRCONNECT_CONNECT_FAILED", ""), Ending::Error { ref title, .. } if title == "Couldn't Connect"));
        let dropped = classify_names("ERRCONNECT_CONNECT_TRANSPORT_FAILED", "", "", "h", true);
        assert!(matches!(dropped, Ending::Error { ref title, .. } if title == "Connection Lost"));
        assert!(matches!(c("ERRCONNECT_SUCCESS", "ERRINFO_SUCCESS"), Ending::Normal));
        assert!(matches!(c("", "ERRINFO_LOGOFF_BY_USER"), Ending::Notice(_)));
        assert!(matches!(c("", "ERRINFO_IDLE_TIMEOUT"), Ending::Notice(_)));
        assert!(matches!(c("ERRCONNECT_SOMETHING_NEW", ""), Ending::Error { auth: false, .. }));
    }

    /// FreeRDP gives the server's reason as its own error.
    #[test]
    fn classifies_server_reasons_given_as_errors() {
        let c = |reason: &str| classify_names(reason, "", "", "h", true);
        let notice = |reason: &str, text: &str| {
            let ending = c(reason);
            assert!(matches!(ending, Ending::Notice(ref n) if n.contains(text)), "{reason}: {ending:?}");
        };
        notice("ERRINFO_LOGOFF_BY_USER", "Signed out");
        notice("ERRINFO_RPC_INITIATED_LOGOFF", "Signed out");
        notice("ERRINFO_RPC_INITIATED_DISCONNECT", "ended the session");
        notice("ERRINFO_IDLE_TIMEOUT", "idle");
        notice("ERRINFO_IDLE_SESSION_LIMIT", "idle");
        notice("ERRINFO_SERVER_SHUTDOWN", "shutting down");
        notice("ERRINFO_SERVER_REBOOT", "restarting");
        notice("ERRINFO_LOGON_TIMEOUT", "too long");
        notice("ERRINFO_DISCONNECTED_BY_OTHER_CONNECTION", "somewhere else");
        assert!(matches!(c("ERRINFO_RPC_INITIATED_DISCONNECT_BY_USER"), Ending::Normal));
        assert!(matches!(c("ERRINFO_SERVER_DENIED_CONNECTION"), Ending::Error { ref title, .. } if title == "Connection Refused"));
        assert!(matches!(c("ERRINFO_SERVER_INSUFFICIENT_PRIVILEGES"), Ending::Error { ref title, .. } if title == "Access Denied"));
        assert!(matches!(c("ERRINFO_SERVER_FRESH_CREDENTIALS_REQUIRED"), Ending::Error { auth: true, .. }));
        assert!(matches!(c("ERRINFO_OUT_OF_MEMORY"), Ending::Error { ref title, .. } if title == "Connection Failed"));
    }

    #[test]
    fn builds_arguments() {
        let p = Profile {
            name: "Work".into(),
            host: "pc:3390".into(),
            username: "alice".into(),
            domain: "CORP".into(),
            share_home: true,
            extra_args: "/gfx:AVC444 '/kbd:layout:0x409'".into(),
            ..Default::default()
        };
        let args = build_args(&p, Kind::Sdl, Some("p,w"), (1600, 900)).unwrap();
        for expected in ["/v:pc:3390", "/u:alice", "/d:CORP", "/p:p,w", "/size:1600x900", "/gfx:AVC444", "/kbd:layout:0x409"] {
            assert!(args.iter().any(|a| a == expected), "missing {expected} in {args:?}");
        }
        assert!(!args.iter().any(|a| a == "/gfx"), "extra /gfx:AVC444 should replace /gfx");
        let plain = build_args(&Profile { extra_args: String::new(), ..p.clone() }, Kind::Sdl, None, (1, 1)).unwrap();
        assert!(plain.iter().any(|a| a == "/gfx"));
        let tuned = build_args(&Profile { extra_args: "-gfx-small-cache".into(), ..p.clone() }, Kind::Sdl, None, (1, 1)).unwrap();
        assert!(tuned.iter().any(|a| a == "/gfx"), "a gfx tuning option shouldn't drop /gfx");
        let off = build_args(&Profile { extra_args: "--gfx:AVC420".into(), ..p.clone() }, Kind::Sdl, None, (1, 1)).unwrap();
        assert!(!off.iter().any(|a| a == "/gfx"));
        let low = build_args(&Profile { extra_args: String::new(), color_depth: 16, ..p.clone() }, Kind::Sdl, None, (1, 1)).unwrap();
        assert!(low.iter().any(|a| a == "/gfx"), "gfx is requested at every colour depth");
        let tab = build_args(&Profile { extra_args: String::new(), ..p.clone() }, Kind::Embedded, None, (1, 1)).unwrap();
        assert!(tab.iter().any(|a| a == gfx_arg(crate::rdp::has_h264())), "tabs use H.264 if the library has it");
        assert!(build_args(&Profile { extra_args: "'oops".into(), ..p.clone() }, Kind::Sdl, None, (1, 1)).is_err());
        assert!(build_args(&p, Kind::Sdl, Some("a\nb"), (1, 1)).is_err());
    }

    #[test]
    fn adapts_to_client() {
        let p = Profile { host: "h".into(), screen: ScreenMode::AllMonitors, ..Default::default() };
        let sdl = build_args(&p, Kind::Sdl, None, (1, 1)).unwrap();
        assert!(!sdl.iter().any(|a| a == "+dynamic-resolution"));
        assert!(!sdl.iter().any(|a| a.starts_with("/floatbar")));
        let x11 = build_args(&p, Kind::X11, None, (1, 1)).unwrap();
        assert!(x11.iter().any(|a| a == "+dynamic-resolution"));
        assert!(x11.iter().any(|a| a.starts_with("/floatbar")));
        assert!(x11.iter().any(|a| a == "/cert:tofu"));
    }

    #[test]
    fn classifies_exits() {
        assert!(matches!(classify(Exit::Code(0), "", "h"), Ending::Normal));
        assert!(matches!(classify(Exit::Stopped, "", "h"), Ending::Normal));
        assert!(matches!(classify(Exit::Code(12), "", "h"), Ending::Notice(_)));
        assert!(matches!(classify(Exit::Signal(11), "", "h"), Ending::Error { .. }));
        assert!(matches!(classify(Exit::Code(134), "", "h"), Ending::Error { auth: true, .. }));
        assert!(matches!(classify(Exit::Code(140), "", "h"), Ending::Error { auth: false, .. }));
        assert!(matches!(classify(Exit::Code(200), "ERRCONNECT_LOGON_FAILURE", "h"), Ending::Error { auth: true, .. }));
        assert!(matches!(classify(Exit::Unknown, "", "h"), Ending::Error { auth: false, .. }));

        let notice = |code, log: &str, text: &str| {
            let ending = classify(Exit::Code(code), log, "h");
            assert!(matches!(ending, Ending::Notice(ref n) if n.contains(text)), "{code} {log}: {ending:?}");
        };
        notice(12, "", "Signed out");
        notice(12, "ERRINFO_LOGOFF_BY_USER (0x0000000C):", "Signed out");
        notice(12, "ERRINFO_SERVER_SHUTDOWN (0x00000019):", "shutting down");
        notice(12, "ERRINFO_SERVER_REBOOT (0x1A)\nERRINFO_LOGOFF_BY_USER (0xC)", "Signed out");
        notice(13, "", "restarting");
        notice(255, "ERRINFO_SERVER_REBOOT (0x0000001A):", "restarting");
        notice(255, "ERRINFO_IDLE_SESSION_LIMIT", "idle");
        assert!(matches!(classify(Exit::Code(255), "", "h"), Ending::Error { .. }));
    }

    #[test]
    fn redacts_secrets() {
        assert_eq!(redact("/p:hunter2"), "/p:********");
        assert_eq!(redact("/gp:Secret123"), "/gp:********");
        assert_eq!(redact("/gateway:g:gw,u:bob,p:pw"), "/gateway:g:gw,u:bob,p:********");
        assert_eq!(redact("/proxy:http://bob:pw@proxy:8080"), "/proxy:http://********@proxy:8080");
        assert_eq!(redact("/v:host"), "/v:host");
        assert_eq!(redact("+clipboard"), "+clipboard");
    }

    #[test]
    fn reads_version() {
        assert_eq!(major_version("This is FreeRDP version 3.10.3 (n/a)"), Some(3));
        assert_eq!(major_version("This is FreeRDP version 2.11.5 (2.11.5)"), Some(2));
        assert_eq!(major_version("nonsense"), None);
    }
}
