//! The SSH agents whose keys can be shared: finding each one's socket, and
//! starting Proton Pass's if it isn't running.

use std::cell::RefCell;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use gtk::{gio, glib};

use super::{gate, make_runtime_dir, runtime_dir};
use crate::managers;

/// Longest an agent may take to list its keys: it can be waiting for an
/// unlock.
const LIST_TIMEOUT: Duration = Duration::from_secs(20);
/// Longest Proton Pass's agent may take to start.
const START_TIMEOUT: Duration = Duration::from_secs(20);
/// How long it may say it has no keys before that's believed.
const KEYS_TIMEOUT: Duration = Duration::from_secs(4);

thread_local! {
    /// The Proton Pass agent PlainRDP started, which ends with the app.
    static STARTED: RefCell<Option<Child>> = const { RefCell::new(None) };
}

/// The sockets of this computer's agents that hold keys: Proton Pass's
/// (started if need be), 1Password's and the system's. At least one.
pub async fn find() -> Result<Vec<PathBuf>, String> {
    let home = glib::home_dir();
    let proton = [glib::user_runtime_dir().join("proton-pass-agent.sock"), home.join(".ssh/proton-pass-agent.sock"), own_socket()];
    let mut others = vec![home.join(".1password/agent.sock")];
    others.extend(std::env::var_os("SSH_AUTH_SOCK").filter(|p| !p.is_empty()).map(PathBuf::from));

    // At the same time: one may be waiting for an unlock.
    let ask = |paths: &[PathBuf]| -> Vec<_> {
        paths.iter().map(|p| (p.clone(), glib::spawn_future_local(keys(p.clone())))).collect()
    };
    let (proton, others) = (ask(&proton), ask(&others));
    let mut found = Vec::new();
    let mut problem = None;
    let mut proton_runs = false;
    for (path, count) in proton {
        // One of these is enough: they'd have the same keys.
        if let Ok(Ok(count)) = count.await
            && !std::mem::replace(&mut proton_runs, true)
            && count > 0
        {
            found.push(path);
        }
    }
    if !proton_runs && managers::pass_cli().is_ok() {
        match start_proton().await {
            Ok(Some(path)) => found.push(path),
            Ok(None) => {}
            Err(e) => problem = Some(e),
        }
    }
    for (path, count) in others {
        if let Ok(Ok(1..)) = count.await {
            found.push(path);
        }
    }
    if !found.is_empty() {
        if let Some(e) = problem {
            eprintln!("plainrdp: {e}");
        }
        return Ok(found);
    }
    Err(problem.unwrap_or_else(|| {
        "No SSH keys were found on this computer. PlainRDP uses those in Proton Pass, 1Password (with Settings › Developer › \
         Use the SSH Agent on, and unlocked) and this computer's SSH agent (add one with ssh-add)."
            .into()
    }))
}

fn own_socket() -> PathBuf {
    runtime_dir().join("proton-pass-agent.sock")
}

/// How many keys the agent at a socket has.
async fn keys(path: PathBuf) -> Result<usize, String> {
    gio::spawn_blocking(move || count_keys(&path).map_err(|e| e.to_string()))
        .await
        .unwrap_or_else(|_| Err("Asking the SSH agent failed.".into()))
}

fn count_keys(path: &Path) -> std::io::Result<usize> {
    gate::list(path, LIST_TIMEOUT).map(|k| k.len())
}

/// Runs Proton Pass's agent on a socket of PlainRDP's own. None if it has
/// no keys.
async fn start_proton() -> Result<Option<PathBuf>, String> {
    make_runtime_dir()?;
    let socket = own_socket();
    let running = STARTED.with_borrow_mut(|c| c.as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(None))));
    let log = runtime_dir().join("proton-pass-agent.log");
    if !running {
        let _ = std::fs::remove_file(&socket);
        let output = std::fs::File::create(&log).map_err(|e| format!("Couldn't start Proton Pass's SSH agent: {e}"))?;
        let errors = output.try_clone().map_err(|e| format!("Couldn't start Proton Pass's SSH agent: {e}"))?;
        let mut command = Command::new(managers::pass_cli()?);
        command.args(["ssh-agent", "start", "--socket-path"]).arg(&socket).stdin(Stdio::null()).stdout(output).stderr(errors);
        // It ends with PlainRDP, however that ends. This is the main
        // thread, whose end is the app's.
        unsafe {
            command.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                Ok(())
            });
        }
        let child = command.spawn().map_err(|e| format!("Couldn't start Proton Pass's SSH agent: {e}"))?;
        STARTED.set(Some(child));
    }
    let started = Instant::now();
    let mut answered = None;
    loop {
        glib::timeout_future(Duration::from_millis(250)).await;
        // It may answer before it has read its keys.
        match keys(socket.clone()).await {
            Ok(0) if answered.get_or_insert_with(Instant::now).elapsed() > KEYS_TIMEOUT => return Ok(None),
            Ok(1..) => return Ok(Some(socket)),
            _ => {}
        }
        let ended = STARTED.with_borrow_mut(|c| c.as_mut().is_none_or(|c| !matches!(c.try_wait(), Ok(None))));
        if ended {
            STARTED.set(None);
            let said = std::fs::read_to_string(&log).unwrap_or_default();
            eprintln!("plainrdp: Proton Pass's SSH agent: {}", said.trim());
            let last = said.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("it ended without saying why").trim();
            return Err(managers::signed_out(&said).unwrap_or_else(|| format!("Proton Pass's SSH agent didn't start: {last}")));
        }
        if started.elapsed() > START_TIMEOUT {
            return Err("Proton Pass's SSH agent didn't start in time.".into());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};

    use super::*;

    fn agent_answering(answer: &'static [u8]) -> PathBuf {
        let path = std::env::temp_dir().join(format!("plainrdp-agent-{}", glib::uuid_string_random()));
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut asked = [0; 5];
            s.read_exact(&mut asked).unwrap();
            assert_eq!(asked, [0, 0, 0, 1, 11]);
            s.write_all(answer).unwrap();
        });
        path
    }

    #[test]
    fn counts_an_agents_keys() {
        for (answer, count) in [
            (&[0, 0, 0, 5, 12, 0, 0, 0, 0][..], Some(0)),
            (&[0, 0, 0, 15, 12, 0, 0, 0, 1, 0, 0, 0, 1, 7, 0, 0, 0, 1, b'k'][..], Some(1)),
            // Refused, too long, and cut short.
            (&[0, 0, 0, 1, 5][..], None),
            (&[255, 255, 255, 255, 12, 0, 0, 0, 1][..], None),
            (&[0, 0, 0, 5, 12][..], None),
        ] {
            let path = agent_answering(answer);
            assert_eq!(count_keys(&path).ok(), count, "{answer:?}");
            let _ = std::fs::remove_file(path);
        }
    }
}
