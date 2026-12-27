//! Use My SSH Keys: while a session is open, Git on the remote computer can
//! sign in with keys from this one. They stay here: an `ssh` running beside
//! the session forwards the SSH agents here (Proton Pass's, 1Password's and
//! the system's), which do the signing.
//!
//! An agent ssh forwards is only for what runs inside that ssh, not for the
//! desktop. So a script it runs there (`remote.sh`) links the agent at a
//! fixed path, which a file of PlainRDP's in `~/.ssh` tells Git's sign-ins
//! to use while it's there.
//!
//! What's forwarded isn't the agents themselves but `gate`, which has the
//! keys of them all and says when one is used.
//!
//! ssh asks its questions (host keys, passwords) through `askpass`.

pub mod agent;
pub mod askpass;
pub mod gate;

use std::cell::{Cell, RefCell};
use std::ffi::OsString;
use std::future::Future;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::{Command, Stdio};
use std::rc::{Rc, Weak};
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gio, glib};

use crate::profile::Profile;

const REMOTE: &str = include_str!("remote.sh");
/// How much of ssh's errors is kept.
const MAX_ERRORS: usize = 16 * 1024;

/// What the user is asked.
pub enum Question {
    /// Trust the server's key? With what ssh says of it.
    HostKey(String),
    /// Set up the remote account, the first time?
    Setup,
    /// The account's password; asked again after a wrong one.
    Password,
    /// Anything else ssh asks, such as a one-time code.
    Other(String),
}

pub enum Answer {
    No,
    Yes,
    Text(String),
}

pub type Ask = Rc<dyn Fn(Question) -> Pin<Box<dyn Future<Output = Answer>>>>;

/// Where ssh signs in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    /// As given to ssh, so its own config applies.
    host: String,
    port: Option<u16>,
    user: Option<String>,
    /// The user's config has ssh use no agent for this host.
    no_agent: bool,
    /// How ssh names the account when it asks for its password.
    pub account: String,
}

/// PlainRDP's private folder for sockets.
fn runtime_dir() -> PathBuf {
    glib::user_runtime_dir().join("plainrdp")
}

fn make_runtime_dir() -> Result<(), String> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(runtime_dir())
        .map_err(|e| format!("Couldn't create {}: {e}", runtime_dir().display()))
}

/// Splits `host`, `host:port`, `[v6]:port` or a bare IPv6 address.
fn split_host(address: &str) -> (String, Option<u16>) {
    let address = address.trim();
    if let Some((host, rest)) = address.strip_prefix('[').and_then(|a| a.split_once(']')) {
        return (host.to_string(), rest.strip_prefix(':').and_then(|p| p.parse().ok()));
    }
    match address.split_once(':') {
        Some((host, port)) if !port.contains(':') => (host.to_string(), port.parse().ok()),
        _ => (address.to_string(), None),
    }
}

/// Where SSH is: the connection's SSH address, or the computer's own if
/// that gives only a port or nothing.
fn ssh_address(p: &Profile) -> (String, Option<u16>) {
    // The computer's port is for RDP, not SSH.
    let computer = || split_host(&p.host).0;
    match p.ssh_host.trim() {
        "" => (computer(), None),
        own => match own.strip_prefix(':').unwrap_or(own).parse() {
            Ok(port) => (computer(), Some(port)),
            Err(_) => split_host(own),
        },
    }
}

/// Extra arguments for ssh, in debug builds only: a test config.
fn debug_args() -> Vec<String> {
    #[cfg(debug_assertions)]
    if let Ok(args) = std::env::var("PLAINRDP_SSH_ARGS") {
        return shlex::split(&args).unwrap_or_default();
    }
    Vec::new()
}

/// Works out the account: the connection's SSH settings, then the user's
/// SSH config, then the desktop login's and the sign-in's usernames.
/// Reading the config can run commands of its own: call it off the main
/// thread.
pub fn target(p: &Profile) -> Result<Target, String> {
    let (host, port) = ssh_address(p);
    if host.is_empty() {
        return Err("This connection has no address for SSH.".into());
    }
    let out = Command::new("ssh")
        .args(debug_args())
        .args(["-G", "--", &host])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("Couldn't run ssh: {e}"))?;
    if !out.status.success() {
        return Err(format!("ssh doesn't accept its settings: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    let config = String::from_utf8_lossy(&out.stdout);
    let local = glib::user_name().to_string_lossy().into_owned();
    Ok(target_from(p, host, port, &config, &local))
}

fn target_from(p: &Profile, host: String, port: Option<u16>, config: &str, local_user: &str) -> Target {
    let value = |key: &str| config.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix(' ')).map(str::to_string);
    let configured = value("user").filter(|u| u != local_user);
    let user = if !p.ssh_user.is_empty() {
        Some(p.ssh_user.clone())
    } else if configured.is_some() || host != split_host(&p.host).0 {
        None
    } else {
        [&p.desktop_user, &p.username].into_iter().find(|u| !u.is_empty()).cloned()
    };
    let shown = user.clone().or(configured).unwrap_or_else(|| local_user.to_string());
    let at = value("hostkeyalias").filter(|a| a != "none").or_else(|| value("hostname")).unwrap_or_else(|| host.clone());
    let no_agent = value("identityagent").as_deref() == Some("none");
    Target { host, port, user, no_agent, account: format!("{shown}@{at}") }
}

/// PlainRDP itself, which ssh runs to ask something.
fn askpass_program() -> Result<PathBuf, String> {
    // Tests run in a program of their own.
    if cfg!(test) {
        return Ok(Path::new(env!("CARGO_MANIFEST_DIR")).join("target/debug/plainrdp"));
    }
    std::env::current_exe().map_err(|e| format!("Couldn't find PlainRDP itself: {e}"))
}

fn ssh_args(target: &Target, gate: &Path, agent: &Path) -> Vec<OsString> {
    let mut forward = OsString::from("ForwardAgent=");
    forward.push(gate);
    let mut args: Vec<OsString> = vec!["ssh".into()];
    args.extend(debug_args().into_iter().map(Into::into));
    args.extend(["-T", "-x", "-S", "none"].map(OsString::from));
    // The first value given wins, over the user's config too.
    for option in [
        forward,
        "RemoteCommand=none".into(),
        "ClearAllForwardings=yes".into(),
        "PermitLocalCommand=no".into(),
        "ForkAfterAuthentication=no".into(),
        "StdinNull=no".into(),
        "StrictHostKeyChecking=ask".into(),
        "NumberOfPasswordPrompts=3".into(),
        "ConnectTimeout=15".into(),
        "ServerAliveInterval=15".into(),
        "ServerAliveCountMax=3".into(),
    ] {
        args.extend([OsString::from("-o"), option]);
    }
    // ssh forwards no agent at all unless it has one for signing in too. It
    // gets the real one, but keeps to the key files its config names.
    if target.no_agent {
        let mut identity = OsString::from("IdentityAgent=");
        identity.push(agent);
        args.extend(["-o".into(), identity, "-o".into(), "IdentitiesOnly=yes".into()]);
    }
    if let Some(port) = target.port {
        args.extend(["-p".into(), port.to_string().into()]);
    }
    if let Some(user) = &target.user {
        args.extend(["-l".into(), user.into()]);
    }
    args.extend(["--".into(), OsString::from(&target.host), format!("exec sh -c '{REMOTE}'").into()]);
    args
}

#[derive(Debug, PartialEq, Eq)]
enum Prompt {
    HostKey,
    Password,
    Other,
}

/// What ssh is asking. Only a question for this very account counts as its
/// password: a computer on the way (ProxyJump) asks for its own.
fn classify(prompt: &str, account: &str) -> Prompt {
    if prompt.contains("Are you sure you want to continue connecting") || prompt.starts_with("Please type 'yes', 'no'") {
        return Prompt::HostKey;
    }
    let plain = prompt.strip_prefix(account).is_some_and(|rest| rest.trim_end() == "'s password:");
    let asked = prompt
        .strip_prefix('(')
        .and_then(|p| p.strip_prefix(account))
        .and_then(|p| p.strip_prefix(") "))
        .is_some_and(|rest| rest.trim().eq_ignore_ascii_case("password:"));
    if plain || asked { Prompt::Password } else { Prompt::Other }
}

/// Why ssh failed, from what it said.
fn explain(errors: &str, account: &str) -> String {
    let has = |s: &str| errors.contains(s);
    let host = account.rsplit('@').next().unwrap_or(account);
    if has("REMOTE HOST IDENTIFICATION HAS CHANGED") {
        format!(
            "The SSH identity of {host} isn't the one it had before. This can mean someone is listening in. \
             If you know why it changed, remove the old one with “ssh-keygen -R {host}”, then connect again."
        )
    } else if has("Host key verification failed") {
        format!("The SSH identity of {host} wasn't trusted.")
    } else if has("Connection refused") {
        format!("{host} isn't running an SSH server. Sharing your keys needs one there.")
    } else if has("Permission denied") || has("Too many authentication failures") {
        format!("Couldn't sign in to {account} over SSH.")
    } else if has("Could not resolve hostname") {
        format!("SSH couldn't find {host}.")
    } else if has("timed out") || has("No route to host") || has("Network is unreachable") {
        format!("{host} didn't answer over SSH.")
    } else {
        let last = errors.lines().rev().map(str::trim).find(|l| !l.is_empty()).unwrap_or("ssh ended without saying why");
        format!("SSH: {last}")
    }
}

/// The ssh running beside a session. Dropping it stops sharing.
#[derive(Default)]
pub struct Link {
    inner: Rc<Inner>,
}

#[derive(Default)]
struct Inner {
    stopped: Cell<bool>,
    ready: Cell<bool>,
    process: RefCell<Option<gio::Subprocess>>,
    stdin: RefCell<Option<gio::OutputStream>>,
    /// Where askpass brings ssh's questions, and the gate.
    sockets: RefCell<Option<[Socket; 2]>>,
}

impl Drop for Link {
    fn drop(&mut self) {
        self.inner.stop();
    }
}

impl Inner {
    /// ssh ended by itself.
    fn finish(&self) {
        self.sockets.take();
        self.stdin.take();
        self.process.take();
    }

    fn stop(&self) {
        self.stopped.set(true);
        self.sockets.take();
        let stdin = self.stdin.take();
        let Some(process) = self.process.take() else { return };
        if !self.ready.get() {
            return process.force_exit();
        }
        // Its end is what tells the script there to tidy up.
        glib::spawn_future_local(async move {
            if let Some(stdin) = stdin {
                let _ = stdin.close_future(glib::Priority::DEFAULT).await;
            }
            glib::timeout_future(Duration::from_secs(3)).await;
            process.force_exit();
        });
    }

    async fn tell(&self, line: &'static str) {
        let stdin = self.stdin.borrow().clone();
        if let Some(stdin) = stdin {
            let _ = stdin.write_all_future(line, glib::Priority::DEFAULT).await;
        }
    }
}

/// A socket of the link's own, gone when dropped.
struct Socket {
    listener: gio::SocketListener,
    path: PathBuf,
}

impl Socket {
    fn listen(name: &str) -> Result<Self, String> {
        make_runtime_dir()?;
        let path = runtime_dir().join(format!("{name}-{}", glib::uuid_string_random()));
        let listener = gio::SocketListener::new();
        listener
            .add_address(
                &gio::UnixSocketAddress::new(&path),
                gio::SocketType::Stream,
                gio::SocketProtocol::Default,
                None::<&glib::Object>,
            )
            .map_err(|e| format!("Couldn't open a socket for ssh: {e}"))?;
        Ok(Self { listener, path })
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        self.listener.close();
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Link {
    pub fn handle(&self) -> Handle {
        Handle { inner: Rc::downgrade(&self.inner) }
    }
}

/// Runs a link without keeping it.
pub struct Handle {
    inner: Weak<Inner>,
}

impl Handle {
    pub fn is_stopped(&self) -> bool {
        self.inner.upgrade().is_none_or(|i| i.stopped.get())
    }

    /// Shares the keys of `agents` (one or more) with `target` until the link is dropped.
    /// `ready` is called once Git there can use them, with whether the
    /// account was set up just now, and `used` each time a key is. Ends when ssh does: with an error unless
    /// the link was dropped.
    pub async fn run(
        &self,
        target: Target,
        agents: Vec<PathBuf>,
        ask: Ask,
        used: gate::Used,
        ready: impl Fn(bool),
    ) -> Result<(), String> {
        let result = run(&self.inner, &target, agents, ask, used, ready).await;
        if self.is_stopped() {
            return Ok(());
        }
        if let Some(i) = self.inner.upgrade() {
            i.finish();
        }
        result
    }
}

async fn run(
    inner: &Weak<Inner>,
    target: &Target,
    agents: Vec<PathBuf>,
    ask: Ask,
    used: gate::Used,
    ready: impl Fn(bool),
) -> Result<(), String> {
    let exe = askpass_program()?;
    let questions = Socket::listen("ask")?;
    let gate = Socket::listen("agent")?;
    let launcher = gio::SubprocessLauncher::new(
        gio::SubprocessFlags::STDIN_PIPE | gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_PIPE,
    );
    launcher.setenv("SSH_ASKPASS", &exe, true);
    launcher.setenv("SSH_ASKPASS_REQUIRE", "force", true);
    launcher.setenv(askpass::SOCKET_VAR, &questions.path, true);
    // Its errors are read.
    launcher.setenv("LC_ALL", "C", true);
    // As above, without an agent of the system's.
    if std::env::var_os("SSH_AUTH_SOCK").is_none_or(|a| !Path::new(&a).exists()) {
        launcher.setenv("SSH_AUTH_SOCK", &agents[0], true);
    }
    let args = ssh_args(target, &gate.path, &agents[0]);
    let args: Vec<_> = args.iter().map(|a| a.as_os_str()).collect();
    let process = launcher.spawn(&args).map_err(|e| format!("Couldn't run ssh: {e}"))?;
    let (Some(stdout), Some(stderr)) = (process.stdout_pipe(), process.stderr_pipe()) else {
        return Err("Couldn't run ssh.".into());
    };
    {
        let Some(i) = inner.upgrade().filter(|i| !i.stopped.get()) else {
            process.force_exit();
            return Ok(());
        };
        glib::spawn_future_local(answer_questions(questions.listener.clone(), target.account.clone(), ask.clone()));
        glib::spawn_future_local(gate::serve(gate.listener.clone(), inner.clone(), agents, used));
        i.stdin.replace(process.stdin_pipe());
        i.process.replace(Some(process.clone()));
        i.sockets.replace(Some([questions, gate]));
    }

    let errors = Rc::new(RefCell::new(String::new()));
    let reading = glib::spawn_future_local({
        let errors = errors.clone();
        async move {
            while let Ok(bytes) = stderr.read_bytes_future(4096, glib::Priority::DEFAULT).await {
                if bytes.is_empty() {
                    break;
                }
                let mut kept = errors.borrow_mut();
                if kept.len() < MAX_ERRORS {
                    kept.push_str(&String::from_utf8_lossy(&bytes));
                }
            }
        }
    });

    let lines = gio::DataInputStream::new(&stdout);
    let mut set_up = false;
    let mut problem = None;
    // Lines of others, such as a login message, are passed over.
    while let Ok(Some(line)) = lines.read_line_utf8_future(glib::Priority::DEFAULT).await {
        let Some(i) = inner.upgrade() else { return Ok(()) };
        match line.trim() {
            "plainrdp:setup" => {
                drop(i);
                set_up = matches!(ask(Question::Setup).await, Answer::Yes);
                let Some(i) = inner.upgrade() else { return Ok(()) };
                i.tell(if set_up { "yes\n" } else { "no\n" }).await;
            }
            "plainrdp:ready" => {
                i.ready.set(true);
                ready(set_up);
            }
            "plainrdp:declined" => problem = Some(String::new()),
            "plainrdp:no-agent" => {
                problem = Some(format!("SSH didn't pass your keys on to {}. Its server may not allow agent forwarding (AllowAgentForwarding).", target.account))
            }
            "plainrdp:setup-failed" => problem = Some(format!("Couldn't write to the .ssh folder of {}.", target.account)),
            _ => {}
        }
    }
    let _ = process.wait_future().await;
    let _ = glib::future_with_timeout(Duration::from_secs(1), reading).await;
    if let Some(problem) = problem {
        // Saying no isn't a failure.
        return if problem.is_empty() { Ok(()) } else { Err(problem) };
    }
    let errors = errors.borrow();
    eprintln!("plainrdp: ssh: {}", errors.trim());
    if inner.upgrade().is_some_and(|i| i.ready.get()) {
        return Err(format!("The SSH connection to {} ended, so your keys aren't shared any more.", target.account));
    }
    Err(explain(&errors, &target.account))
}

/// Answers ssh's questions, one at a time, until the listener closes.
async fn answer_questions(listener: gio::SocketListener, account: String, ask: Ask) {
    while let Ok((connection, _)) = listener.accept_future().await {
        let lines = gio::DataInputStream::new(&connection.input_stream());
        let Ok(Some(line)) = lines.read_line_utf8_future(glib::Priority::DEFAULT).await else { continue };
        let Ok(question) = serde_json::from_str::<askpass::Asked>(&line) else { continue };
        let answer = match classify(&question.prompt, &account) {
            Prompt::HostKey => match ask(Question::HostKey(question.prompt)).await {
                Answer::Yes => Some("yes".to_string()),
                _ => Some("no".to_string()),
            },
            Prompt::Password => text(ask(Question::Password).await),
            Prompt::Other => text(ask(Question::Other(question.prompt)).await),
        };
        let mut reply = serde_json::to_string(&askpass::Reply { answer }).unwrap_or_default();
        reply.push('\n');
        let _ = connection.output_stream().write_all_future(reply, glib::Priority::DEFAULT).await;
    }
}

fn text(answer: Answer) -> Option<String> {
    match answer {
        Answer::Text(t) => Some(t),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
