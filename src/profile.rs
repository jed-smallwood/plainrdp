//! Connection profiles, stored as Windows-compatible `.rdp` files.
//!
//! Standard mstsc keys are used wherever one exists, so the files open in
//! Windows Remote Desktop too. Settings mstsc has no key for are stored under
//! `x-plainrdp …` keys, and any key we don't understand is preserved as-is.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScreenMode {
    #[default]
    Window,
    Fullscreen,
    AllMonitors,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Audio {
    #[default]
    Local,
    Remote,
    Off,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Network {
    #[default]
    Auto,
    Lan,
    Broadband,
    Modem,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Client {
    /// SDL client if installed, otherwise X11.
    #[default]
    Auto,
    Sdl,
    X11,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CertPolicy {
    /// Let FreeRDP ask when it sees an unknown or changed certificate.
    #[default]
    Ask,
    /// Accept silently the first time, ask only if it later changes.
    TrustFirstUse,
    /// Accept any certificate (insecure).
    Ignore,
}

/// The avatar colours offered in the editor, as sRGB.
pub const PALETTE: &[(&str, (f64, f64, f64))] = &[
    ("blue", (0.20, 0.47, 0.96)),
    ("purple", (0.56, 0.33, 0.86)),
    ("pink", (0.91, 0.30, 0.55)),
    ("red", (0.89, 0.27, 0.24)),
    ("orange", (0.95, 0.55, 0.16)),
    ("green", (0.22, 0.68, 0.36)),
    ("teal", (0.13, 0.62, 0.66)),
    ("graphite", (0.45, 0.47, 0.50)),
];

/// Where the login typed into the remote desktop's own login screen (such
/// as GNOME's) comes from. PlainRDP types it when asked; it isn't part of
/// the RDP sign-in.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum DesktopLogin {
    #[default]
    None,
    /// `desktop_user` here; password in the keyring.
    Own,
    /// A password manager item (`op://…` or `pass://…`).
    Manager(String),
}

impl DesktopLogin {
    /// From the `.rdp` value: `own`, or a password manager reference.
    fn parse(value: &str) -> Self {
        if value == "own" {
            DesktopLogin::Own
        } else if crate::managers::Manager::of(value).is_some() {
            DesktopLogin::Manager(value.to_string())
        } else {
            DesktopLogin::None
        }
    }

    fn to_value(&self) -> Option<String> {
        match self {
            DesktopLogin::None => None,
            DesktopLogin::Own => Some("own".into()),
            DesktopLogin::Manager(reference) => Some(reference.clone()),
        }
    }
}

const KEY_ID: &str = "x-plainrdp id";
const KEY_COLOR: &str = "x-plainrdp color";
const KEY_AVATAR: &str = "x-plainrdp avatar";
const KEY_SEPARATE: &str = "x-plainrdp separate window";
const KEY_PASSWORD_REF: &str = "x-plainrdp password ref";
const KEY_DESKTOP_LOGIN: &str = "x-plainrdp desktop login";
const KEY_DESKTOP_USER: &str = "x-plainrdp desktop user";
const KEY_DESKTOP_PASSWORD_ONLY: &str = "x-plainrdp desktop password only";
const KEY_SSH_KEYS: &str = "x-plainrdp ssh keys";
const KEY_SSH_HOST: &str = "x-plainrdp ssh address";
const KEY_SSH_USER: &str = "x-plainrdp ssh user";
const KEY_CERTS: &str = "x-plainrdp certificates";
const KEY_EXTRA: &str = "x-plainrdp extra args";
const KEY_CLIENT: &str = "x-plainrdp client";
/// Earlier names of the app (rdp-launcher, Frontdesk, EasyRDP); their keys
/// are still read.
const LEGACY_KEY_PREFIXES: &[&str] = &["x-easyrdp ", "x-frontdesk ", "x-rdplauncher "];

#[derive(Clone, Debug)]
pub struct Profile {
    /// Stable id; picks the default colour.
    pub id: String,
    pub name: String,
    /// `host` or `host:port`.
    pub host: String,
    pub username: String,
    pub domain: String,

    pub screen: ScreenMode,
    /// Window size; `None` picks one from the monitor size.
    pub size: Option<(u32, u32)>,
    pub dynamic_resolution: bool,
    /// mstsc-style bar at the top of full-screen sessions (X11 client only).
    pub connection_bar: bool,
    pub color_depth: u32,

    pub clipboard: bool,
    pub audio: Audio,
    pub microphone: bool,
    pub share_home: bool,
    pub printers: bool,
    pub smartcards: bool,

    pub gateway: String,
    pub network: Network,
    pub certificates: CertPolicy,
    pub extra_args: String,
    pub client: Client,

    /// Palette colour name for the avatar; empty picks one from the id.
    pub color: String,
    /// File name of the avatar picture in `avatars_dir()`, or empty.
    pub avatar: String,
    /// Run the session in FreeRDP's own window instead of a tab.
    pub separate_window: bool,

    /// A password manager item (`op://Vault/Item` for 1Password,
    /// `pass://Vault/Item` for Proton Pass) for the sign-in's username and
    /// password, used instead of the keyring when set.
    pub password_ref: String,
    /// The login to type into the remote desktop's own login screen.
    pub desktop_login: DesktopLogin,
    /// Username for that login.
    pub desktop_user: String,
    /// Type only the password: for login screens that list users.
    pub desktop_password_only: bool,

    /// The remote computer may use this one's SSH keys while connected (see
    /// `sshkeys`).
    pub ssh_keys: bool,
    /// The SSH server's address, if it isn't the computer's: `host`,
    /// `host:port`, just a port, or a name from the user's SSH config.
    pub ssh_host: String,
    /// The SSH username, if it isn't the desktop login's.
    pub ssh_user: String,

    /// File this profile was loaded from; `None` for unsaved connections.
    pub path: Option<PathBuf>,
    /// Entries we don't interpret, kept so round-tripping is lossless.
    pub other: Vec<(String, String, String)>,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            host: String::new(),
            username: String::new(),
            domain: String::new(),
            screen: ScreenMode::Window,
            size: None,
            dynamic_resolution: true,
            connection_bar: true,
            color_depth: 32,
            clipboard: true,
            audio: Audio::Local,
            microphone: false,
            share_home: false,
            printers: false,
            smartcards: false,
            gateway: String::new(),
            network: Network::Auto,
            certificates: CertPolicy::Ask,
            extra_args: String::new(),
            client: Client::Auto,
            color: String::new(),
            avatar: String::new(),
            separate_window: false,
            password_ref: String::new(),
            desktop_login: DesktopLogin::None,
            desktop_user: String::new(),
            desktop_password_only: false,
            ssh_keys: false,
            ssh_host: String::new(),
            ssh_user: String::new(),
            path: None,
            other: Vec::new(),
        }
    }
}

impl Profile {
    pub fn new_for_host(host: &str) -> Self {
        Self {
            name: host.to_string(),
            host: host.to_string(),
            ..Default::default()
        }
    }

    /// `DOMAIN\user`, `user`, or empty.
    pub fn display_user(&self) -> String {
        match (self.domain.is_empty(), self.username.is_empty()) {
            (_, true) => String::new(),
            (true, false) => self.username.clone(),
            (false, false) => format!("{}\\{}", self.domain, self.username),
        }
    }

    /// The palette entry for the avatar: the chosen colour, or one picked
    /// from the id (the name for a connection that has none yet).
    pub fn palette_entry(&self) -> &'static (&'static str, (f64, f64, f64)) {
        PALETTE.iter().find(|(n, _)| *n == self.color).unwrap_or_else(|| {
            let seed = if self.id.is_empty() { &self.name } else { &self.id };
            let hash = seed.bytes().fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32));
            &PALETTE[hash as usize % PALETTE.len()]
        })
    }

    /// Whether the session opens in a tab (PlainRDP draws it) rather than
    /// in FreeRDP's own window.
    pub fn opens_in_tab(&self) -> bool {
        !self.separate_window
    }

    /// Whether the desktop in a tab changes size with it. On all monitors, it
    /// always does.
    pub fn follows_tab(&self) -> bool {
        self.screen == ScreenMode::AllMonitors || self.dynamic_resolution && self.size.is_none()
    }

    /// Path of the avatar picture, if there is one.
    pub fn avatar_path(&self) -> Option<PathBuf> {
        let a = &self.avatar;
        if a.is_empty() || a.starts_with('.') || a.contains(['/', '\\']) {
            return None;
        }
        let p = avatars_dir().join(a);
        p.is_file().then_some(p)
    }

    /// Up to two letters for the default avatar (see `initials`).
    pub fn initials(&self) -> String {
        initials(&self.name)
    }

    /// Sets username and domain from `DOMAIN\user` or `user` input.
    pub fn set_user(&mut self, input: &str) {
        let input = input.trim();
        match input.split_once('\\') {
            Some((domain, user)) => {
                self.domain = domain.to_string();
                self.username = user.to_string();
            }
            None => {
                self.domain.clear();
                self.username = input.to_string();
            }
        }
    }

    pub fn parse(text: &str) -> Self {
        let mut p = Profile::default();
        let (mut fullscreen, mut multimon) = (false, false);
        let (mut width, mut height) = (0u32, 0u32);
        let mut gateway_usage = 1;
        let mut drives = String::new();

        for line in text.lines() {
            let line = line.trim_start_matches('\u{feff}').trim_end_matches('\r');
            let mut parts = line.splitn(3, ':');
            let (Some(key), Some(kind), Some(value)) = (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            let int = || value.trim().parse::<i64>().unwrap_or(0);
            let key_lower = key.trim().to_ascii_lowercase();
            let key_lower = match LEGACY_KEY_PREFIXES.iter().find_map(|p| key_lower.strip_prefix(p)) {
                Some(rest) => format!("x-plainrdp {rest}"),
                None => key_lower,
            };
            match key_lower.as_str() {
                KEY_ID => p.id = value.trim().to_string(),
                KEY_COLOR => p.color = value.trim().to_string(),
                KEY_AVATAR => p.avatar = value.trim().to_string(),
                KEY_SEPARATE => p.separate_window = int() != 0,
                KEY_PASSWORD_REF => p.password_ref = value.trim().to_string(),
                KEY_DESKTOP_LOGIN => p.desktop_login = DesktopLogin::parse(value.trim()),
                KEY_DESKTOP_USER => p.desktop_user = value.trim().to_string(),
                KEY_DESKTOP_PASSWORD_ONLY => p.desktop_password_only = int() != 0,
                KEY_SSH_KEYS => p.ssh_keys = int() != 0,
                KEY_SSH_HOST => p.ssh_host = value.trim().to_string(),
                KEY_SSH_USER => p.ssh_user = value.trim().to_string(),
                "full address" => p.host = value.trim().to_string(),
                "username" => p.username = value.to_string(),
                "domain" => p.domain = value.to_string(),
                "screen mode id" => fullscreen = int() == 2,
                "use multimon" => multimon = int() == 1,
                "desktopwidth" => width = int().clamp(0, 16384) as u32,
                "desktopheight" => height = int().clamp(0, 16384) as u32,
                "dynamic resolution" => p.dynamic_resolution = int() != 0,
                "displayconnectionbar" => p.connection_bar = int() != 0,
                "session bpp" => {
                    p.color_depth = match int() {
                        15 | 16 => 16,
                        24 => 24,
                        _ => 32,
                    }
                }
                "redirectclipboard" => p.clipboard = int() != 0,
                "audiomode" => {
                    p.audio = match int() {
                        1 => Audio::Remote,
                        2 => Audio::Off,
                        _ => Audio::Local,
                    }
                }
                "audiocapturemode" => p.microphone = int() != 0,
                "drivestoredirect" => drives = value.trim().to_string(),
                "redirectprinters" => p.printers = int() != 0,
                "redirectsmartcards" => p.smartcards = int() != 0,
                "gatewayhostname" => p.gateway = value.trim().to_string(),
                "gatewayusagemethod" => gateway_usage = int(),
                "connection type" => {
                    p.network = match int() {
                        6 => Network::Lan,
                        2..=5 => Network::Broadband,
                        1 => Network::Modem,
                        _ => Network::Auto,
                    }
                }
                KEY_CERTS => {
                    p.certificates = match value.trim() {
                        "tofu" => CertPolicy::TrustFirstUse,
                        "ignore" => CertPolicy::Ignore,
                        _ => CertPolicy::Ask,
                    }
                }
                KEY_EXTRA => p.extra_args = value.to_string(),
                KEY_CLIENT => {
                    p.client = match value.trim() {
                        "sdl" => Client::Sdl,
                        "x11" => Client::X11,
                        _ => Client::Auto,
                    }
                }
                _ => p
                    .other
                    .push((key.to_string(), kind.to_string(), value.to_string())),
            }
        }

        p.screen = match (fullscreen, multimon) {
            (false, _) => ScreenMode::Window,
            (true, false) => ScreenMode::Fullscreen,
            (true, true) => ScreenMode::AllMonitors,
        };
        // mstsc writes the monitor size for full-screen connections, which
        // isn't a useful window size, so only keep it for windowed ones.
        if !fullscreen && width > 0 && height > 0 {
            p.size = Some((width, height));
        }
        // Only "*" (all drives) maps to sharing the home folder; anything
        // more specific is kept as-is rather than widened.
        if drives == "*" {
            p.share_home = true;
        } else if !drives.is_empty() {
            p.other.push(("drivestoredirect".into(), "s".into(), drives));
        }
        if gateway_usage == 0 {
            p.gateway.clear();
        }
        if p.domain.is_empty() && p.username.contains('\\') {
            let user = p.username.clone();
            p.set_user(&user);
        }
        p
    }

    pub fn to_rdp(&self) -> String {
        let mut out = String::new();
        let mut put = |key: &str, kind: &str, value: &str| {
            out.push_str(&format!("{key}:{kind}:{value}\r\n"));
        };
        let b = |v: bool| if v { "1" } else { "0" };

        put("full address", "s", &self.host);
        put("username", "s", &self.username);
        if !self.domain.is_empty() {
            put("domain", "s", &self.domain);
        }
        let fullscreen = self.screen != ScreenMode::Window;
        put("screen mode id", "i", if fullscreen { "2" } else { "1" });
        put("use multimon", "i", b(self.screen == ScreenMode::AllMonitors));
        if let Some((w, h)) = self.size {
            put("desktopwidth", "i", &w.to_string());
            put("desktopheight", "i", &h.to_string());
        }
        put("dynamic resolution", "i", b(self.dynamic_resolution));
        put("displayconnectionbar", "i", b(self.connection_bar));
        put("session bpp", "i", &self.color_depth.to_string());
        put("redirectclipboard", "i", b(self.clipboard));
        let audio = match self.audio {
            Audio::Local => "0",
            Audio::Remote => "1",
            Audio::Off => "2",
        };
        put("audiomode", "i", audio);
        put("audiocapturemode", "i", b(self.microphone));
        let kept_drives = self.other.iter().any(|(k, _, _)| k.eq_ignore_ascii_case("drivestoredirect"));
        if self.share_home || !kept_drives {
            put("drivestoredirect", "s", if self.share_home { "*" } else { "" });
        }
        put("redirectprinters", "i", b(self.printers));
        put("redirectsmartcards", "i", b(self.smartcards));
        put("gatewayhostname", "s", &self.gateway);
        put("gatewayusagemethod", "i", if self.gateway.is_empty() { "0" } else { "1" });
        let network = match self.network {
            Network::Auto => "7",
            Network::Lan => "6",
            Network::Broadband => "4",
            Network::Modem => "1",
        };
        put("connection type", "i", network);
        let certs = match self.certificates {
            CertPolicy::Ask => "ask",
            CertPolicy::TrustFirstUse => "tofu",
            CertPolicy::Ignore => "ignore",
        };
        put(KEY_CERTS, "s", certs);
        if !self.extra_args.is_empty() {
            put(KEY_EXTRA, "s", &self.extra_args);
        }
        if !self.id.is_empty() {
            put(KEY_ID, "s", &self.id);
        }
        if !self.color.is_empty() {
            put(KEY_COLOR, "s", &self.color);
        }
        if !self.avatar.is_empty() {
            put(KEY_AVATAR, "s", &self.avatar);
        }
        if self.separate_window {
            put(KEY_SEPARATE, "i", "1");
        }
        if !self.password_ref.is_empty() {
            put(KEY_PASSWORD_REF, "s", &self.password_ref);
        }
        if let Some(value) = self.desktop_login.to_value() {
            put(KEY_DESKTOP_LOGIN, "s", &value);
        }
        if !self.desktop_user.is_empty() {
            put(KEY_DESKTOP_USER, "s", &self.desktop_user);
        }
        if self.desktop_password_only {
            put(KEY_DESKTOP_PASSWORD_ONLY, "i", "1");
        }
        if self.ssh_keys {
            put(KEY_SSH_KEYS, "i", "1");
        }
        if !self.ssh_host.is_empty() {
            put(KEY_SSH_HOST, "s", &self.ssh_host);
        }
        if !self.ssh_user.is_empty() {
            put(KEY_SSH_USER, "s", &self.ssh_user);
        }
        match self.client {
            Client::Auto => {}
            Client::Sdl => put(KEY_CLIENT, "s", "sdl"),
            Client::X11 => put(KEY_CLIENT, "s", "x11"),
        }
        for (key, kind, value) in &self.other {
            if self.share_home && key.eq_ignore_ascii_case("drivestoredirect") {
                continue;
            }
            put(key, kind, value);
        }
        out
    }
}

/// Up to two letters for the default avatar: the first letters of the
/// first two words, or for one word its first letter and last digit
/// ("Dev01" → "D1") or else its second letter ("Web" → "We").
pub fn initials(name: &str) -> String {
    let words: Vec<&str> = name
        .split(|c: char| c.is_whitespace() || c == '-' || c == '_' || c == '.')
        .filter(|w| !w.is_empty())
        .collect();
    let first = |w: &str| w.chars().next().map(|c| c.to_uppercase().collect::<String>()).unwrap_or_default();
    match words.as_slice() {
        [] => "?".into(),
        [one] => {
            let mut s = first(one);
            if let Some(d) = one.chars().last().filter(|c| c.is_ascii_digit())
                && one.chars().count() > 1
            {
                s.push(d);
            } else if let Some(c) = one.chars().nth(1) {
                s.extend(c.to_lowercase());
            }
            s
        }
        [a, b, ..] => first(a) + &first(b),
    }
}

pub fn new_id() -> String {
    gtk::glib::uuid_string_random().to_string()
}

// ---------------------------------------------------------------------------
// Storage

/// PlainRDP's own folder in the user's data folder.
pub fn data_dir() -> PathBuf {
    gtk::glib::user_data_dir().join("plainrdp")
}

pub fn connections_dir() -> PathBuf {
    data_dir().join("connections")
}

pub fn avatars_dir() -> PathBuf {
    data_dir().join("avatars")
}

/// Copies a picture into the avatars folder as a 256-pixel square PNG,
/// cropped to the middle. Returns its file name.
pub fn store_avatar(src: &Path) -> Result<String, String> {
    use gtk::gdk_pixbuf::{InterpType, Pixbuf};
    let picture = Pixbuf::from_file(src).map_err(|e| format!("{} isn't a picture PlainRDP can use: {e}", src.display()))?;
    let (w, h) = (picture.width(), picture.height());
    let side = w.min(h);
    let square = picture.new_subpixbuf((w - side) / 2, (h - side) / 2, side, side);
    let scaled = square.scale_simple(256, 256, InterpType::Hyper).ok_or("Couldn't resize the picture.")?;
    let dir = avatars_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("Couldn't create {}: {e}", dir.display()))?;
    let file = format!("{}.png", new_id());
    scaled
        .savev(dir.join(&file), "png", &[])
        .map_err(|e| format!("Couldn't save the picture: {e}"))?;
    Ok(file)
}

/// Removes an avatar picture that no connection in `profiles` uses.
pub fn remove_avatar_if_unused(file: &str, profiles: &[Profile]) {
    let p = Profile { avatar: file.to_string(), ..Default::default() };
    if let Some(path) = p.avatar_path()
        && !profiles.iter().any(|o| o.avatar == file)
    {
        let _ = fs::remove_file(path);
    }
}

/// Moves data and logs from the app's earlier names (EasyRDP, Frontdesk,
/// rdp-launcher; newest first) the first time PlainRDP runs.
pub fn migrate_from_old_names() {
    for base in [gtk::glib::user_data_dir(), gtk::glib::user_cache_dir()] {
        let new = base.join("plainrdp");
        if new.exists() {
            continue;
        }
        if let Some(old) = ["easyrdp", "frontdesk", "rdp-launcher"].map(|n| base.join(n)).into_iter().find(|d| d.is_dir())
            && let Err(e) = fs::rename(&old, &new)
        {
            eprintln!("couldn't move {} to {}: {e}", old.display(), new.display());
        }
    }
}

/// Decodes an .rdp file: mstsc writes UTF-16LE with a BOM, others use UTF-8.
fn decode(bytes: &[u8]) -> String {
    let utf16 = |be: bool| {
        let units: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| if be { u16::from_be_bytes([c[0], c[1]]) } else { u16::from_le_bytes([c[0], c[1]]) })
            .collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xFF, 0xFE, ..] => utf16(false),
        [0xFE, 0xFF, ..] => utf16(true),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// Encodes as UTF-16LE with a BOM, which is what mstsc itself writes.
fn encode(text: &str) -> Vec<u8> {
    let mut out = vec![0xFF, 0xFE];
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

fn name_from_path(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

pub fn read_file(path: &Path) -> io::Result<Profile> {
    let mut profile = Profile::parse(&decode(&fs::read(path)?));
    profile.name = name_from_path(path);
    Ok(profile)
}

/// Reads an .rdp file from outside the app. Settings that weaken security
/// or reach the local machine are turned off, since the file may come from
/// anyone; the returned list names what was reset.
pub fn import_file(path: &Path) -> io::Result<(Profile, Vec<&'static str>)> {
    let mut profile = read_file(path)?;
    let mut reset = Vec::new();
    if profile.certificates == CertPolicy::Ignore {
        profile.certificates = CertPolicy::Ask;
        reset.push("certificate checking");
    }
    if !profile.extra_args.trim().is_empty() {
        profile.extra_args.clear();
        reset.push("extra arguments");
    }
    if profile.share_home {
        profile.share_home = false;
        reset.push("home folder sharing");
    }
    // A password manager reference would let the file's author pick which
    // of your secrets is sent to the computer the file names.
    if !profile.password_ref.trim().is_empty() {
        profile.password_ref.clear();
        reset.push("the password manager item");
    }
    if profile.desktop_login != DesktopLogin::None || !profile.desktop_user.is_empty() {
        profile.desktop_login = DesktopLogin::None;
        profile.desktop_user.clear();
        profile.desktop_password_only = false;
        reset.push("the desktop login");
    }
    Ok((profile, reset))
}

pub fn write_file(profile: &Profile, path: &Path) -> io::Result<()> {
    let tmp = path.with_extension("rdp.tmp");
    fs::write(&tmp, encode(&profile.to_rdp()))?;
    fs::rename(&tmp, path)
}

pub fn load_all() -> Vec<Profile> {
    let Ok(entries) = fs::read_dir(connections_dir()) else {
        return Vec::new();
    };
    let mut profiles: Vec<Profile> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("rdp")))
        .filter_map(|path| {
            let mut profile = read_file(&path).ok()?;
            profile.path = Some(path);
            Some(profile)
        })
        .collect();
    profiles.sort_by_key(|p| p.name.to_lowercase());
    profiles
}

fn file_name_for(name: &str) -> String {
    let cleaned: String = name
        .trim()
        .chars()
        .map(|c| if c == '/' || c == '\0' || c.is_control() { '-' } else { c })
        .collect();
    let cleaned = cleaned.trim_start_matches('.').trim();
    if cleaned.is_empty() {
        "Connection".to_string()
    } else {
        cleaned.to_string()
    }
}

/// Saves the profile under its name, renaming its file if the name changed
/// and picking a unique file name if another connection already uses it.
pub fn save(profile: &mut Profile) -> io::Result<()> {
    if profile.id.is_empty() {
        profile.id = new_id();
    }
    let dir = connections_dir();
    fs::create_dir_all(&dir)?;

    let base = file_name_for(&profile.name);
    let mut path = dir.join(format!("{base}.rdp"));
    let mut n = 2;
    while path.exists() && Some(&path) != profile.path.as_ref() {
        path = dir.join(format!("{base} ({n}).rdp"));
        n += 1;
    }

    write_file(profile, &path)?;
    if let Some(old) = &profile.path
        && *old != path
    {
        let _ = fs::remove_file(old);
    }
    profile.name = name_from_path(&path);
    profile.path = Some(path);
    Ok(())
}

pub fn delete(profile: &Profile) -> io::Result<()> {
    match &profile.path {
        Some(path) => fs::remove_file(path),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initials_match_the_mac_app() {
        assert_eq!(initials("Dev01"), "D1");
        assert_eq!(initials("web"), "We");
        assert_eq!(initials("build server"), "BS");
        assert_eq!(initials("db-prod.example"), "DP");
        assert_eq!(initials("  "), "?");
    }

    #[test]
    fn keeps_avatar_keys_shared_with_the_mac_app() {
        let p = Profile::parse("full address:s:h\r\nx-plainrdp id:s:abc\r\nx-plainrdp color:s:teal\r\nx-plainrdp avatar:s:abc.png\r\n");
        assert_eq!((p.id.as_str(), p.color.as_str(), p.avatar.as_str()), ("abc", "teal", "abc.png"));
        assert!(p.other.is_empty());
        let q = Profile::parse(&p.to_rdp());
        assert_eq!((q.id, q.color, q.avatar), (p.id, p.color, p.avatar));
        assert_eq!(Profile::parse(&Profile::default().to_rdp()).color, "");
    }

    #[test]
    fn opens_in_a_tab_unless_told_otherwise() {
        let p = Profile::default();
        assert!(p.opens_in_tab());
        let separate = Profile { separate_window: true, ..Default::default() };
        assert!(!separate.opens_in_tab());
        assert!(Profile::parse(&separate.to_rdp()).separate_window);
        assert!(Profile { screen: ScreenMode::AllMonitors, ..Default::default() }.opens_in_tab());
    }

    #[test]
    fn picks_a_colour_like_the_mac_app() {
        let chosen = Profile { color: "pink".into(), ..Default::default() };
        assert_eq!(chosen.palette_entry().0, "pink");
        let p = Profile { id: "a".into(), ..Default::default() };
        assert_eq!(p.palette_entry().0, PALETTE[97 % PALETTE.len()].0);
    }

    #[test]
    fn keeps_ssh_keys_settings() {
        let p = Profile { ssh_keys: true, ssh_host: "dev:2222".into(), ssh_user: "me".into(), ..Default::default() };
        let q = Profile::parse(&p.to_rdp());
        assert_eq!((q.ssh_keys, q.ssh_host.as_str(), q.ssh_user.as_str()), (true, "dev:2222", "me"));
        assert!(q.other.is_empty());
        // Never on unless it says so.
        assert!(!Profile::default().to_rdp().contains("ssh"));
    }

    #[test]
    fn avatar_names_stay_in_the_avatars_folder() {
        for bad in ["../x.png", "..", ".hidden", "a/b.png", "a\\b.png"] {
            assert_eq!(Profile { avatar: bad.into(), ..Default::default() }.avatar_path(), None, "{bad}");
        }
    }

    #[test]
    fn parses_mstsc_file() {
        let text = "screen mode id:i:2\r\nuse multimon:i:1\r\ndesktopwidth:i:3840\r\n\
                    full address:s:pc.example.com:3390\r\nusername:s:CORP\\alice\r\n\
                    audiomode:i:2\r\ndrivestoredirect:s:*\r\nsome future key:i:5\r\n";
        let bytes = encode(text);
        let p = Profile::parse(&decode(&bytes));
        assert_eq!(p.host, "pc.example.com:3390");
        assert_eq!(p.username, "alice");
        assert_eq!(p.domain, "CORP");
        assert_eq!(p.screen, ScreenMode::AllMonitors);
        assert_eq!(p.size, None);
        assert_eq!(p.audio, Audio::Off);
        assert!(p.share_home);
        assert!(p.to_rdp().contains("some future key:i:5\r\n"));
    }

    #[test]
    fn reads_legacy_keys() {
        let p = Profile::parse(
            "full address:s:h\nx-rdplauncher client:s:x11\nx-frontdesk certificates:s:tofu\nx-easyrdp extra args:s:/log-level:WARN\n",
        );
        assert_eq!(p.client, Client::X11);
        assert_eq!(p.certificates, CertPolicy::TrustFirstUse);
        let out = p.to_rdp();
        assert!(out.contains("x-plainrdp client:s:x11") && out.contains("x-plainrdp certificates:s:tofu"));
        assert_eq!(p.extra_args, "/log-level:WARN");
        assert!(out.contains("x-plainrdp extra args:s:/log-level:WARN"));
        assert!(!out.contains("rdplauncher") && !out.contains("x-frontdesk") && !out.contains("x-easyrdp"));
    }

    #[test]
    fn keeps_specific_drives() {
        let p = Profile::parse("full address:s:h\ndrivestoredirect:s:DynamicDrives\n");
        assert!(!p.share_home);
        let out = p.to_rdp();
        assert_eq!(out.matches("drivestoredirect").count(), 1);
        assert!(out.contains("drivestoredirect:s:DynamicDrives"));
        let shared = Profile { share_home: true, ..p };
        assert!(shared.to_rdp().contains("drivestoredirect:s:*") && shared.to_rdp().matches("drivestoredirect").count() == 1);
    }

    #[test]
    fn import_resets_risky_settings() {
        let dir = std::env::temp_dir().join(format!("plainrdp-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Work.rdp");
        let risky = "full address:s:h\r\ndrivestoredirect:s:*\r\n\
                     x-plainrdp certificates:s:ignore\r\nx-easyrdp extra args:s:/drive:root,/\r\n";
        fs::write(&path, encode(risky)).unwrap();
        let (p, reset) = import_file(&path).unwrap();
        assert_eq!(p.name, "Work");
        assert_eq!(p.certificates, CertPolicy::Ask);
        assert!(p.extra_args.is_empty() && !p.share_home);
        assert_eq!(reset, ["certificate checking", "extra arguments", "home folder sharing"]);
        assert!(!p.to_rdp().contains("/drive:root"));

        // Safe settings come through untouched, with nothing reported.
        fs::write(&path, "full address:s:h\r\nx-plainrdp certificates:s:tofu\r\n").unwrap();
        let (p, reset) = import_file(&path).unwrap();
        assert_eq!(p.certificates, CertPolicy::TrustFirstUse);
        assert!(reset.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn keeps_desktop_logins() {
        for login in [DesktopLogin::Own, DesktopLogin::Manager("op://Private/Desk".into()), DesktopLogin::Manager("pass://Personal/Desk".into())] {
            let p = Profile {
                password_ref: "pass://Personal/Dev01".into(),
                desktop_login: login.clone(),
                desktop_user: "jsmith".into(),
                desktop_password_only: true,
                ..Default::default()
            };
            let q = Profile::parse(&p.to_rdp());
            assert_eq!(q.password_ref, p.password_ref);
            assert_eq!((q.desktop_login, q.desktop_user.as_str(), q.desktop_password_only), (login, "jsmith", true));
        }
        assert_eq!(Profile::parse("x-plainrdp desktop login:s:bogus\n").desktop_login, DesktopLogin::None);
        assert!(!Profile::default().to_rdp().contains("desktop"));
    }

    #[test]
    fn set_user_without_domain_clears_it() {
        let mut p = Profile { username: "alice".into(), domain: "CORP".into(), ..Default::default() };
        p.set_user("bob");
        assert_eq!((p.domain.as_str(), p.username.as_str()), ("", "bob"));
    }

    #[test]
    fn round_trips() {
        let p = Profile {
            host: "h".into(),
            username: "u".into(),
            domain: "d".into(),
            size: Some((1920, 1080)),
            network: Network::Lan,
            certificates: CertPolicy::TrustFirstUse,
            extra_args: "/gfx:AVC444".into(),
            client: Client::X11,
            ..Default::default()
        };
        let q = Profile::parse(&p.to_rdp());
        assert_eq!(
            (q.host, q.username, q.domain, q.size, q.network, q.certificates, q.extra_args, q.client),
            (p.host, p.username, p.domain, p.size, p.network, p.certificates, p.extra_args, p.client)
        );
    }
}
