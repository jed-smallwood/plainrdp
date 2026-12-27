//! Password managers: a connection's sign-in, or its desktop login, can come
//! from an item in one, read through its official command-line tool when
//! it's needed:
//! - 1Password (`op://Vault/Item` references, the `op` CLI), which unlocks
//!   through the 1Password app when its CLI integration is on;
//! - Proton Pass (`pass://Vault/Item` references, the `pass-cli` CLI), which
//!   uses the session from `pass-cli login`.
//!
//! The tools can wait for an unlock prompt: everything here blocks, so call
//! it off the main thread (`gio::spawn_blocking`).

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Deserialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Manager {
    OnePassword,
    ProtonPass,
}

impl Manager {
    pub const ALL: [Manager; 2] = [Manager::OnePassword, Manager::ProtonPass];

    /// The manager a reference belongs to, from its prefix.
    pub fn of(reference: &str) -> Option<Manager> {
        let r = reference.trim();
        Manager::ALL.into_iter().find(|m| r.starts_with(m.prefix()))
    }

    pub fn name(self) -> &'static str {
        match self {
            Manager::OnePassword => "1Password",
            Manager::ProtonPass => "Proton Pass",
        }
    }

    pub fn prefix(self) -> &'static str {
        match self {
            Manager::OnePassword => "op://",
            Manager::ProtonPass => "pass://",
        }
    }

    /// Shown in the reference field and in messages.
    pub fn example(self) -> &'static str {
        match self {
            Manager::OnePassword => "op://Private/Server",
            Manager::ProtonPass => "pass://Personal/Server",
        }
    }

    /// Checks a reference typed into the editor.
    pub fn check(self, reference: &str) -> Result<(), String> {
        if Manager::of(reference) != Some(self) {
            return Err(format!("{} references start with “{}”, like {}.", self.name(), self.prefix(), self.example()));
        }
        match self {
            Manager::OnePassword => split_reference(reference).map(|_| ()),
            Manager::ProtonPass => split_pass_reference(reference).map(|_| ()),
        }
    }
}

/// Reads the username (if the item has one) and password from a password
/// manager item. A reference to a single field gives just the password.
pub fn read_login(reference: &str) -> Result<(Option<String>, String), String> {
    match Manager::of(reference) {
        Some(Manager::OnePassword) => op_read_login(reference),
        Some(Manager::ProtonPass) => pass_read_login(reference),
        None => Err(format!(
            "“{}” isn't a password manager reference. Use one like {} or {}.",
            reference.trim(),
            Manager::OnePassword.example(),
            Manager::ProtonPass.example()
        )),
    }
}

/// An item offered in the editor's picker.
#[derive(Clone, Debug)]
pub struct VaultItem {
    pub title: String,
    pub vault: String,
    pub reference: String,
}

/// Login items in a password manager, for picking one in the editor.
pub fn list_items(manager: Manager) -> Result<Vec<VaultItem>, String> {
    match manager {
        Manager::OnePassword => op_list_items(),
        Manager::ProtonPass => pass_list_items_with(&pass_tool()?),
    }
}

/// A command-line tool, if installed: on the PATH, or where a desktop
/// session's PATH often leaves out: ~/.local/bin and Homebrew's.
fn find_tool(name: &str) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    let home = gtk::glib::home_dir();
    dirs.extend([home.join(".local/bin"), PathBuf::from("/home/linuxbrew/.linuxbrew/bin"), home.join(".linuxbrew/bin")]);
    dirs.into_iter().map(|d| d.join(name)).find(|p| p.is_file())
}

/// Readable names where they're safe in a reference.
fn safe(s: &str) -> bool {
    !s.is_empty() && !s.contains('/') && s.trim() == s
}

// -- 1Password -----------------------------------------------------------------

fn op(args: &[&str]) -> Result<String, String> {
    let op = find_tool("op").ok_or_else(|| {
        "The 1Password CLI isn't installed. Install it (see developer.1password.com/docs/cli), then turn on \
         Settings › Developer › Integrate with 1Password CLI in the 1Password app."
            .to_string()
    })?;
    let out = Command::new(op)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("Couldn't run the 1Password CLI: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        let err = err.trim().trim_start_matches("[ERROR]").trim();
        // Drop the timestamp op puts first ("2026/12/19 05:48:00 ...").
        let err = match err.split_once(' ') {
            Some((date, rest)) if date.contains('/') => rest.split_once(' ').map(|(_, r)| r).unwrap_or(rest),
            _ => err,
        };
        Err(op_message(err))
    }
}

/// A short message for an error from `op`. Its own messages run to several
/// lines of options; the first line says what's wrong, and the full text
/// goes to the terminal.
fn op_message(err: &str) -> String {
    eprintln!("plainrdp: 1Password CLI: {err}");
    if err.contains("No accounts configured for use with 1Password CLI") {
        return "1Password isn't connected to its CLI. Open the 1Password app and check that Settings › Developer › \
                Integrate with 1Password CLI is on, then try again."
            .into();
    }
    let first = err.lines().next().unwrap_or("").trim();
    if first.is_empty() { "1Password: the CLI failed without saying why.".into() } else { format!("1Password: {first}") }
}

/// Splits a reference into its item part and the field it names, if any:
/// `op://Vault/Item` → (`op://Vault/Item`, None) and
/// `op://Vault/Item/password` → (`op://Vault/Item`, Some("password")).
fn split_reference(reference: &str) -> Result<(String, Option<String>), String> {
    let rest = reference
        .trim()
        .strip_prefix("op://")
        .ok_or_else(|| "1Password references start with “op://”, like op://Private/Server.".to_string())?;
    let parts: Vec<&str> = rest.split('/').filter(|s| !s.is_empty()).collect();
    match parts.as_slice() {
        [vault, item] => Ok((format!("op://{vault}/{item}"), None)),
        [vault, item, field @ ..] => Ok((format!("op://{vault}/{item}"), Some(field.join("/")))),
        _ => Err("A 1Password reference needs a vault and an item, like op://Private/Server.".into()),
    }
}

fn op_read_login(reference: &str) -> Result<(Option<String>, String), String> {
    let (item, field) = split_reference(reference)?;
    if let Some(field) = field {
        let password = op(&["read", "--no-newline", &format!("{item}/{field}")])?;
        return Ok((None, password));
    }
    let password = op(&["read", "--no-newline", &format!("{item}/password")])?;
    let username = op(&["read", "--no-newline", &format!("{item}/username")]).ok().filter(|u| !u.is_empty());
    Ok((username, password))
}

#[derive(Deserialize)]
struct OpListItem {
    id: String,
    title: String,
    vault: OpVault,
}

#[derive(Deserialize)]
struct OpVault {
    id: String,
    #[serde(default)]
    name: String,
}

fn op_list_items() -> Result<Vec<VaultItem>, String> {
    let json = op(&["item", "list", "--categories", "Login,Password,Server", "--format", "json"])?;
    op_items_from(&json)
}

fn op_items_from(json: &str) -> Result<Vec<VaultItem>, String> {
    let items: Vec<OpListItem> = serde_json::from_str(json).map_err(|e| format!("Unexpected output from the 1Password CLI: {e}"))?;
    let mut out: Vec<VaultItem> = items
        .into_iter()
        .map(|i| {
            let vault = if safe(&i.vault.name) { i.vault.name.clone() } else { i.vault.id.clone() };
            let item = if safe(&i.title) { i.title.clone() } else { i.id.clone() };
            VaultItem { title: i.title, vault: i.vault.name, reference: format!("op://{vault}/{item}") }
        })
        .collect();
    out.sort_by_key(|i| (i.vault.to_lowercase(), i.title.to_lowercase()));
    Ok(out)
}

// -- Proton Pass (the official `pass-cli`) ---------------------------------------
//
// `item view URI` prints just the field's value and a newline; `vault list`
// and `item list` take `--output json`; with no session, commands fail with
// "This operation requires an authenticated client".

/// What an error says when Proton Pass needs signing in, which PlainRDP
/// can do itself (see `proton::sign_in`).
const SIGNED_OUT: &str = "Proton Pass isn't signed in.";

/// Whether an error from here means Proton Pass needs signing in.
pub fn needs_proton_sign_in(error: &str) -> bool {
    error.starts_with(SIGNED_OUT)
}

/// The message for what pass-cli says when it has no session.
pub fn signed_out(output: &str) -> Option<String> {
    output.contains("requires an authenticated client").then(|| format!("{SIGNED_OUT} Sign in to use its items."))
}

pub fn pass_cli() -> Result<PathBuf, String> {
    pass_tool()
}

fn pass_tool() -> Result<PathBuf, String> {
    find_tool("pass-cli").ok_or_else(|| {
        "The Proton Pass CLI isn't installed. Install it (see proton.me/pass/download), then try again.".to_string()
    })
}

/// Runs `tool` (pass-cli; a stand-in in tests).
fn pass(tool: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new(tool)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("Couldn't run the Proton Pass CLI: {e}"))?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
    }
    let err = String::from_utf8_lossy(&out.stderr);
    let err = err.trim();
    if let Some(message) = signed_out(err) {
        return Err(message);
    }
    let err = err.strip_prefix("Error:").unwrap_or(err).trim();
    let err = if err.is_empty() { "the CLI failed without saying why" } else { err };
    Err(format!(
        "Proton Pass: {err}\nIf its session is locked, unlock it with “pass-cli session unlock” in a terminal."
    ))
}

/// Splits a Proton Pass reference into vault, item and optional field.
/// Proton's own references always name a field
/// (`pass://Vault/Item/password`); `pass://Vault/Item` is shorthand for the
/// item's username and password.
fn split_pass_reference(reference: &str) -> Result<(String, String, Option<String>), String> {
    let rest = reference
        .trim()
        .strip_prefix("pass://")
        .ok_or_else(|| "Proton Pass references start with “pass://”, like pass://Personal/Server.".to_string())?;
    let parts: Vec<&str> = rest.split('/').collect();
    match parts.as_slice() {
        [vault, item] if !vault.is_empty() && !item.is_empty() => Ok((vault.to_string(), item.to_string(), None)),
        [vault, item, field] if !vault.is_empty() && !item.is_empty() && !field.is_empty() => {
            Ok((vault.to_string(), item.to_string(), Some(field.to_string())))
        }
        _ => Err("A Proton Pass reference needs a vault and an item, like pass://Personal/Server.".into()),
    }
}

/// One field's value. pass-cli ends it with a single newline; anything
/// else (even trailing spaces) belongs to the value.
fn pass_field(tool: &Path, vault: &str, item: &str, field: &str) -> Result<String, String> {
    let out = pass(tool, &["item", "view", &format!("pass://{vault}/{item}/{field}")])?;
    Ok(out.strip_suffix('\n').map(|s| s.strip_suffix('\r').unwrap_or(s)).unwrap_or(&out).to_string())
}

fn pass_read_login(reference: &str) -> Result<(Option<String>, String), String> {
    let (vault, item, field) = split_pass_reference(reference)?;
    pass_read_login_with(&pass_tool()?, &vault, &item, field.as_deref())
}

fn pass_read_login_with(tool: &Path, vault: &str, item: &str, field: Option<&str>) -> Result<(Option<String>, String), String> {
    if let Some(field) = field {
        return Ok((None, pass_field(tool, vault, item, field)?));
    }
    let password = pass_field(tool, vault, item, "password")?;
    let username = pass_field(tool, vault, item, "username").ok().filter(|u| !u.is_empty());
    Ok((username, password))
}

#[derive(Deserialize)]
struct PassVaults {
    vaults: Vec<PassVault>,
}

#[derive(Deserialize)]
struct PassVault {
    name: String,
    share_id: String,
}

#[derive(Deserialize)]
struct PassItems {
    items: Vec<PassItem>,
}

#[derive(Deserialize)]
struct PassItem {
    id: serde_json::Value,
    title: String,
}

/// Text of an id, whether the CLI writes it as a string or not.
fn id_text(v: &serde_json::Value) -> String {
    v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string())
}

/// Login items in every Proton Pass vault. References use names where
/// they're unambiguous (pass-cli silently picks one of several items with
/// the same title) and ids otherwise.
fn pass_list_items_with(tool: &Path) -> Result<Vec<VaultItem>, String> {
    let bad = |e: serde_json::Error| format!("Unexpected output from the Proton Pass CLI: {e}");
    let vaults: PassVaults = serde_json::from_str(&pass(tool, &["vault", "list", "--output", "json"])?).map_err(bad)?;
    let vault_names: Vec<&str> = vaults.vaults.iter().map(|v| v.name.as_str()).collect();
    let mut out = Vec::new();
    for vault in &vaults.vaults {
        let json = pass(
            tool,
            &["item", "list", "--share-id", &vault.share_id, "--filter-type", "login", "--filter-state", "active", "--output", "json"],
        )?;
        let items: PassItems = serde_json::from_str(&json).map_err(bad)?;
        let titles: Vec<&str> = items.items.iter().map(|i| i.title.as_str()).collect();
        let vault_ref = if safe(&vault.name) && vault_names.iter().filter(|n| **n == vault.name).count() == 1 {
            vault.name.clone()
        } else {
            vault.share_id.clone()
        };
        for item in &items.items {
            let unique = titles.iter().filter(|t| **t == item.title).count() == 1;
            let item_ref = if safe(&item.title) && unique { item.title.clone() } else { id_text(&item.id) };
            out.push(VaultItem { title: item.title.clone(), vault: vault.name.clone(), reference: format!("pass://{vault_ref}/{item_ref}") });
        }
    }
    out.sort_by_key(|i| (i.vault.to_lowercase(), i.title.to_lowercase()));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn splits_references() {
        assert_eq!(split_reference("op://Private/Dev01").unwrap(), ("op://Private/Dev01".into(), None));
        assert_eq!(split_reference("op://Private/Dev01/password").unwrap(), ("op://Private/Dev01".into(), Some("password".into())));
        assert_eq!(
            split_reference("op://Private/Dev01/Section/pin").unwrap(),
            ("op://Private/Dev01".into(), Some("Section/pin".into()))
        );
        assert!(split_reference("Private/Dev01").is_err());
        assert!(split_reference("op://Private").is_err());
    }

    #[test]
    fn tells_managers_apart() {
        assert_eq!(Manager::of("op://Private/Server"), Some(Manager::OnePassword));
        assert_eq!(Manager::of(" pass://Personal/Server"), Some(Manager::ProtonPass));
        assert_eq!(Manager::of("Personal/Server"), None);
        assert!(read_login("Personal/Server").is_err());
        assert!(Manager::OnePassword.check("pass://Personal/Server").is_err());
        assert!(Manager::ProtonPass.check("pass://Personal/Server").is_ok());
    }

    #[test]
    fn splits_proton_references() {
        let s = |r: &str| split_pass_reference(r);
        assert_eq!(s("pass://Personal/Server").unwrap(), ("Personal".into(), "Server".into(), None));
        assert_eq!(
            s("pass://My Vault/Build Server/password").unwrap(),
            ("My Vault".into(), "Build Server".into(), Some("password".into()))
        );
        assert_eq!(s("pass://Work/Deploy/Staging.password").unwrap().2, Some("Staging.password".into()));
        for bad in ["pass://Personal", "pass://Personal/", "pass://Personal/Server/", "pass://", "op://A/B", "pass:///Server"] {
            assert!(s(bad).is_err(), "{bad} should be refused");
        }
    }

    #[test]
    fn lists_onepassword_items() {
        let json = r#"[
            {"id": "i1", "title": "Dev01", "vault": {"id": "v1", "name": "Private"}},
            {"id": "i2", "title": "a/b", "vault": {"id": "v2", "name": "Work"}}
        ]"#;
        let refs: Vec<String> = op_items_from(json).unwrap().into_iter().map(|i| i.reference).collect();
        assert_eq!(refs, ["op://Private/Dev01", "op://Work/i2"]);
    }

    /// Tests that write and run a stand-in take turns: a script being
    /// written while another test starts a process can be left open in
    /// that child, and running it then fails with "Text file busy".
    static STAND_INS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn take_turn() -> std::sync::MutexGuard<'static, ()> {
        STAND_INS.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A stand-in for pass-cli 2.8.2: the same output formats, and it
    /// insists on the arguments the real one accepts.
    fn fake_pass_cli(name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("plainrdp-test-{}-{name}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("pass-cli");
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    const SIGNED_IN: &str = r#"
case "$*" in
  "vault list --output json")
    printf '{\n  "vaults": [\n    {"name": "Personal", "vault_id": "v1", "share_id": "s1"},\n    {"name": "Work/Ops", "vault_id": "v2", "share_id": "s2"}\n  ]\n}\n' ;;
  "item list --share-id s1 --filter-type login --filter-state active --output json")
    printf '{"items": [
      {"id": "i1", "share_id": "s1", "vault_id": "v1", "state": "Active", "flags": [], "title": "Dev01", "item_type": "login"},
      {"id": "i2", "share_id": "s1", "vault_id": "v1", "state": "Active", "flags": [], "title": "Twin", "item_type": "login"},
      {"id": "i3", "share_id": "s1", "vault_id": "v1", "state": "Active", "flags": [], "title": "Twin", "item_type": "login"}
    ], "folders": []}\n' ;;
  "item list --share-id s2 --filter-type login --filter-state active --output json")
    printf '{"items": [{"id": "i9", "share_id": "s2", "vault_id": "v2", "state": "Active", "flags": [], "title": "Build Server", "item_type": "login"}]}\n' ;;
  "item view pass://Personal/Dev01/password") printf 'p@ss word \n' ;;
  "item view pass://Personal/Dev01/username") printf 'DEV\\jsmith\n' ;;
  "item view pass://Personal/Dev01/pin") printf '1234\n' ;;
  *) echo "Error: unexpected arguments: $*" >&2; exit 2 ;;
esac"#;

    #[test]
    fn reads_proton_logins() {
        let _turn = take_turn();
        let tool = fake_pass_cli("read", SIGNED_IN);
        let (user, password) = pass_read_login_with(&tool, "Personal", "Dev01", None).unwrap();
        // Only pass-cli's own newline goes; the trailing space is the password's.
        assert_eq!(password, "p@ss word ");
        assert_eq!(user.as_deref(), Some("DEV\\jsmith"));
        assert_eq!(pass_read_login_with(&tool, "Personal", "Dev01", Some("pin")).unwrap(), (None, "1234".into()));
    }

    #[test]
    fn lists_proton_items() {
        let _turn = take_turn();
        let tool = fake_pass_cli("list", SIGNED_IN);
        let items = pass_list_items_with(&tool).unwrap();
        let refs: Vec<(&str, &str)> = items.iter().map(|i| (i.title.as_str(), i.reference.as_str())).collect();
        assert_eq!(
            refs,
            [
                // Readable names where unambiguous; ids for duplicate titles
                // and for a vault name with a slash.
                ("Dev01", "pass://Personal/Dev01"),
                ("Twin", "pass://Personal/i2"),
                ("Twin", "pass://Personal/i3"),
                ("Build Server", "pass://s2/Build Server"),
            ]
        );
    }

    #[test]
    fn shortens_onepassword_errors() {
        // As op 2.x prints it when the desktop app integration is off.
        let err = "No accounts configured for use with 1Password CLI.\n\
                   - Turn on the 1Password desktop app integration to sign in with the accounts you've added to the app.\n\
                   - Add an account manually with 'op account add'.";
        let msg = op_message(err);
        assert!(msg.contains("Integrate with 1Password CLI") && !msg.contains('\n'), "{msg}");
        assert_eq!(op_message("item \"Server\" isn't in vault \"Private\"\nmore"), "1Password: item \"Server\" isn't in vault \"Private\"");
    }

    #[test]
    fn explains_proton_sign_in() {
        let _turn = take_turn();
        let tool = fake_pass_cli("signed-out", "echo 'Error: This operation requires an authenticated client' >&2; exit 1");
        let err = pass_read_login_with(&tool, "Personal", "Dev01", None).unwrap_err();
        assert!(needs_proton_sign_in(&err), "{err}");

        let tool = fake_pass_cli("other", "echo 'Error: Error retrieving item' >&2; exit 1");
        let err = pass_read_login_with(&tool, "Personal", "Dev01", None).unwrap_err();
        assert!(err.starts_with("Proton Pass: Error retrieving item"), "{err}");
    }
}
