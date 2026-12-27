//! Passwords in the desktop keyring (GNOME Keyring / KWallet via Secret Service).
//!
//! Entries are keyed by host, user and domain rather than by connection name,
//! so renaming a connection keeps its password and connections to the same
//! account share one.

use std::collections::HashMap;

use libsecret::{Schema, SchemaAttributeType, SchemaFlags};

use crate::profile::{DesktopLogin, Profile};

const SCHEMA: &str = "io.github.jed_smallwood.PlainRDP.Password";
/// Passwords saved under the app's earlier names, newest first: EasyRDP,
/// Frontdesk, rdp-launcher.
const LEGACY_SCHEMAS: &[&str] = &[
    "io.github.jed_smallwood.EasyRDP.Password",
    "io.github.jed_smallwood.Frontdesk.Password",
    "io.github.RdpLauncher.Password",
];

fn schema_named(name: &str) -> Schema {
    let attrs = HashMap::from([
        ("host", SchemaAttributeType::String),
        ("username", SchemaAttributeType::String),
        ("domain", SchemaAttributeType::String),
    ]);
    Schema::new(name, SchemaFlags::NONE, attrs)
}

fn schema() -> Schema {
    schema_named(SCHEMA)
}

/// Moves a password saved under an earlier name to the current schema.
fn migrate_legacy(p: &Profile) -> Option<String> {
    LEGACY_SCHEMAS.iter().find_map(|name| {
        let legacy = schema_named(name);
        let found: String = libsecret::password_lookup_sync(Some(&legacy), attributes(p), gtk::gio::Cancellable::NONE)
            .ok()??
            .into();
        if store(p, &found).is_ok() {
            let _ = libsecret::password_clear_sync(Some(&legacy), attributes(p), gtk::gio::Cancellable::NONE);
        }
        Some(found)
    })
}

fn attributes(p: &Profile) -> HashMap<&str, &str> {
    HashMap::from([
        ("host", p.host.as_str()),
        ("username", p.username.as_str()),
        ("domain", p.domain.as_str()),
    ])
}

pub fn lookup(p: &Profile) -> Option<String> {
    if p.host.is_empty() || p.username.is_empty() {
        return None;
    }
    match libsecret::password_lookup_sync(Some(&schema()), attributes(p), gtk::gio::Cancellable::NONE) {
        Ok(Some(found)) => Some(found.into()),
        Ok(None) => migrate_legacy(p),
        Err(err) => {
            eprintln!("keyring lookup failed: {err}");
            None
        }
    }
}

pub fn store(p: &Profile, password: &str) -> Result<(), String> {
    let label = format!("Remote desktop password for {} on {}", p.display_user(), p.host);
    libsecret::password_store_sync(
        Some(&schema()),
        attributes(p),
        Some(libsecret::COLLECTION_DEFAULT),
        &label,
        password,
        gtk::gio::Cancellable::NONE,
    )
    .map_err(|e| e.to_string())
}

pub fn clear(p: &Profile) {
    if p.host.is_empty() || p.username.is_empty() {
        return;
    }
    if let Err(err) = libsecret::password_clear_sync(Some(&schema()), attributes(p), gtk::gio::Cancellable::NONE) {
        eprintln!("keyring clear failed: {err}");
    }
}

// -- Desktop logins ------------------------------------------------------------
//
// The password typed into a login screen inside the remote desktop (see
// `DesktopLogin`). Kept by connection id: it belongs to one connection.

const DESKTOP_SCHEMA: &str = "io.github.jed_smallwood.PlainRDP.DesktopPassword";

fn desktop_schema() -> Schema {
    Schema::new(DESKTOP_SCHEMA, SchemaFlags::NONE, HashMap::from([("id", SchemaAttributeType::String)]))
}

pub fn desktop_password(id: &str) -> Option<String> {
    if id.is_empty() {
        return None;
    }
    match libsecret::password_lookup_sync(Some(&desktop_schema()), HashMap::from([("id", id)]), gtk::gio::Cancellable::NONE) {
        Ok(found) => found.map(Into::into),
        Err(err) => {
            eprintln!("keyring lookup failed: {err}");
            None
        }
    }
}

pub fn store_desktop_password(p: &Profile, password: &str) -> Result<(), String> {
    let label = format!("Desktop login for {}", p.name);
    libsecret::password_store_sync(
        Some(&desktop_schema()),
        HashMap::from([("id", p.id.as_str())]),
        Some(libsecret::COLLECTION_DEFAULT),
        &label,
        password,
        gtk::gio::Cancellable::NONE,
    )
    .map_err(|e| e.to_string())
}

pub fn clear_desktop_password(id: &str) {
    if id.is_empty() {
        return;
    }
    if let Err(err) = libsecret::password_clear_sync(Some(&desktop_schema()), HashMap::from([("id", id)]), gtk::gio::Cancellable::NONE) {
        eprintln!("keyring clear failed: {err}");
    }
}

// -- SSH passwords -------------------------------------------------------------
//
// For sharing SSH keys (see `sshkeys`), when neither a key nor the desktop
// login signs in. Kept by connection id too.

const SSH_SCHEMA: &str = "io.github.jed_smallwood.PlainRDP.SshPassword";

fn ssh_schema() -> Schema {
    // The account, so a password isn't sent to another after an edit.
    let attrs = HashMap::from([("id", SchemaAttributeType::String), ("account", SchemaAttributeType::String)]);
    Schema::new(SSH_SCHEMA, SchemaFlags::NONE, attrs)
}

pub fn ssh_password(id: &str, account: &str) -> Option<String> {
    if id.is_empty() {
        return None;
    }
    let attrs = HashMap::from([("id", id), ("account", account)]);
    match libsecret::password_lookup_sync(Some(&ssh_schema()), attrs, gtk::gio::Cancellable::NONE) {
        Ok(found) => found.map(Into::into),
        Err(err) => {
            eprintln!("keyring lookup failed: {err}");
            None
        }
    }
}

pub fn store_ssh_password(id: &str, account: &str, password: &str) -> Result<(), String> {
    libsecret::password_store_sync(
        Some(&ssh_schema()),
        HashMap::from([("id", id), ("account", account)]),
        Some(libsecret::COLLECTION_DEFAULT),
        &format!("SSH password for {account}"),
        password,
        gtk::gio::Cancellable::NONE,
    )
    .map_err(|e| e.to_string())
}

/// Clears a connection's SSH passwords, for any account.
pub fn clear_ssh_passwords(id: &str) {
    if id.is_empty() {
        return;
    }
    if let Err(err) = libsecret::password_clear_sync(Some(&ssh_schema()), HashMap::from([("id", id)]), gtk::gio::Cancellable::NONE) {
        eprintln!("keyring clear failed: {err}");
    }
}

/// The username (None to type the password only) and password to type
/// into the remote desktop's login screen. May read a password manager,
/// which can wait for an unlock: call it off the main thread.
pub fn resolve_desktop(p: &Profile) -> Result<(Option<String>, String), String> {
    let (user, password) = match &p.desktop_login {
        DesktopLogin::None => {
            return Err("This connection has no desktop login. Add one in Edit Connection › General.".into());
        }
        DesktopLogin::Own => {
            let password = desktop_password(&p.id).ok_or_else(|| {
                "No desktop password is saved for this connection. Enter it in Edit Connection › General.".to_string()
            })?;
            (p.desktop_user.clone(), password)
        }
        DesktopLogin::Manager(reference) => {
            let (user, password) = crate::managers::read_login(reference)?;
            (user.unwrap_or_else(|| p.desktop_user.clone()), password)
        }
    };
    if p.desktop_password_only {
        return Ok((None, password));
    }
    // Login screens such as GNOME's want a plain username, not DOMAIN\user.
    let user = user.rsplit('\\').next().unwrap_or_default().trim().to_string();
    if user.is_empty() {
        return Err("The desktop login has no username. Add one in Edit Connection › General, or turn on “Type the Password Only”.".into());
    }
    Ok((Some(user), password))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_schemas_cover_every_earlier_name() {
        assert!(!LEGACY_SCHEMAS.contains(&SCHEMA));
        for old in ["EasyRDP", "Frontdesk", "RdpLauncher"] {
            assert!(LEGACY_SCHEMAS.iter().any(|s| s.contains(&format!(".{old}.Password"))), "{old}");
        }
    }
}
