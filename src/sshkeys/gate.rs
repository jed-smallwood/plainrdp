//! Stands between a remote computer and the SSH agents here, as one agent
//! with the keys of them all. The remote computer can list the keys and use
//! them, and each use is reported. Nothing else an agent can do, such as
//! adding or removing keys, gets through.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gio, glib};

use super::Inner;

const FAILURE: u8 = 5;
const REQUEST_IDENTITIES: u8 = 11;
const IDENTITIES_ANSWER: u8 = 12;
const SIGN_REQUEST: u8 = 13;
const SIGN_RESPONSE: u8 = 14;
/// ssh's own limit on a message.
const MAX_MESSAGE: usize = 256 * 1024;
/// The agent may ask for an unlock of its own first.
const AGENT_TIMEOUT: Duration = Duration::from_secs(120);

/// A key, as an agent lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    pub blob: Vec<u8>,
    pub name: String,
}

/// What a signature is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// An SSH sign-in, with the username.
    SignIn(String),
    /// Signing a file or message, with its kind ("git" for commits).
    Signature(String),
    Unknown,
}

/// Told of each key the remote computer has used, and for what.
pub type Used = Rc<dyn Fn(Key, Purpose)>;

/// Reads SSH's length-prefixed strings.
struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(taken)
    }

    fn number(&mut self) -> Option<usize> {
        Some(u32::from_be_bytes(self.take(4)?.try_into().ok()?) as usize)
    }

    fn string(&mut self) -> Option<&'a [u8]> {
        let n = self.number()?;
        self.take(n)
    }
}

/// Text from the other side, made safe to show.
fn shown(text: &[u8]) -> String {
    let text = String::from_utf8_lossy(text);
    let kept: String = text.chars().filter(|c| !c.is_control() && !('\u{200b}'..='\u{206f}').contains(c)).take(64).collect();
    kept.trim().to_string()
}

/// Sends one message to an agent and gives its answer.
fn exchange(agent: &Path, message: &[u8], timeout: Duration) -> std::io::Result<Vec<u8>> {
    let mut agent = UnixStream::connect(agent)?;
    agent.set_read_timeout(Some(timeout))?;
    agent.set_write_timeout(Some(timeout))?;
    agent.write_all(&framed(message))?;
    let mut length = [0; 4];
    agent.read_exact(&mut length)?;
    let length = u32::from_be_bytes(length) as usize;
    if !(1..=MAX_MESSAGE).contains(&length) {
        return Err(std::io::Error::other("not an SSH agent's answer"));
    }
    let mut answer = vec![0; length];
    agent.read_exact(&mut answer)?;
    Ok(answer)
}

fn framed(message: &[u8]) -> Vec<u8> {
    [&(message.len() as u32).to_be_bytes(), message].concat()
}

/// The keys an agent has.
pub fn list(agent: &Path, timeout: Duration) -> std::io::Result<Vec<Key>> {
    let answer = exchange(agent, &[REQUEST_IDENTITIES], timeout)?;
    parse_keys(&answer).ok_or_else(|| std::io::Error::other("not an SSH agent's list of keys"))
}

fn parse_keys(answer: &[u8]) -> Option<Vec<Key>> {
    let (&IDENTITIES_ANSWER, rest) = answer.split_first()? else { return None };
    let mut fields = Fields(rest);
    let count = fields.number()?;
    (0..count).map(|_| Some(Key { blob: fields.string()?.to_vec(), name: shown(fields.string()?) })).collect()
}

/// The key and the purpose of a request to sign.
fn parse_sign_request(message: &[u8]) -> Option<(Vec<u8>, Purpose)> {
    let (&SIGN_REQUEST, rest) = message.split_first()? else { return None };
    let mut fields = Fields(rest);
    let blob = fields.string()?.to_vec();
    let data = fields.string()?;
    fields.number()?;
    fields.0.is_empty().then(|| (blob, purpose(data)))
}

fn purpose(data: &[u8]) -> Purpose {
    if let Some(rest) = data.strip_prefix(b"SSHSIG") {
        return Fields(rest).string().map_or(Purpose::Unknown, |kind| Purpose::Signature(shown(kind)));
    }
    // RFC 4252, section 7.
    let sign_in = || {
        let mut fields = Fields(data);
        fields.string()?;
        if fields.take(1)? != [50] {
            return None;
        }
        let user = fields.string()?;
        (fields.string()? == b"ssh-connection").then(|| Purpose::SignIn(shown(user)))
    };
    sign_in().unwrap_or(Purpose::Unknown)
}

/// Serves connections to the gate's socket until it closes.
pub(super) async fn serve(listener: gio::SocketListener, link: Weak<Inner>, agents: Vec<PathBuf>, used: Used) {
    while let Ok((connection, _)) = listener.accept_future().await {
        glib::spawn_future_local(converse(connection, link.clone(), agents.clone(), used.clone()));
    }
}

async fn converse(connection: gio::SocketConnection, link: Weak<Inner>, agents: Vec<PathBuf>, used: Used) {
    let (input, output) = (connection.input_stream(), connection.output_stream());
    while let Some(message) = read_message(&input).await {
        let answer = answer(message, &link, &agents, &used).await.unwrap_or_else(|| vec![FAILURE]);
        if output.write_all_future(framed(&answer), glib::Priority::DEFAULT).await.is_err() {
            return;
        }
    }
}

async fn read_message(input: &gio::InputStream) -> Option<Vec<u8>> {
    let read = async |n: usize| match input.read_all_future(vec![0; n], glib::Priority::DEFAULT).await {
        Ok((bytes, got, None)) if got == n => Some(bytes),
        _ => None,
    };
    let length = u32::from_be_bytes(read(4).await?.try_into().ok()?) as usize;
    if !(1..=MAX_MESSAGE).contains(&length) {
        return None;
    }
    read(length).await
}

/// The keys of every agent that answers, each once, with its agent.
async fn list_all(agents: &[PathBuf]) -> Vec<(Key, PathBuf)> {
    // At the same time: one may be waiting for an unlock.
    let asked: Vec<_> = agents
        .iter()
        .map(|agent| {
            let path = agent.clone();
            (agent, gio::spawn_blocking(move || list(&path, AGENT_TIMEOUT)))
        })
        .collect();
    let mut all: Vec<(Key, PathBuf)> = Vec::new();
    for (agent, keys) in asked {
        for key in keys.await.ok().and_then(Result::ok).unwrap_or_default() {
            if !all.iter().any(|(k, _)| k.blob == key.blob) {
                all.push((key, agent.clone()));
            }
        }
    }
    all
}

fn keys_answer(keys: &[(Key, PathBuf)]) -> Vec<u8> {
    let mut answer = vec![IDENTITIES_ANSWER];
    answer.extend((keys.len() as u32).to_be_bytes());
    for (key, _) in keys {
        answer.extend(framed(&key.blob));
        answer.extend(framed(key.name.as_bytes()));
    }
    answer
}

/// The answer to a request, or None to refuse it.
async fn answer(message: Vec<u8>, link: &Weak<Inner>, agents: &[PathBuf], used: &Used) -> Option<Vec<u8>> {
    let shared = || link.upgrade().is_some_and(|l| !l.stopped.get());
    if !shared() {
        return None;
    }
    if message == [REQUEST_IDENTITIES] {
        return Some(keys_answer(&list_all(agents).await));
    }
    let (blob, purpose) = parse_sign_request(&message)?;
    let (key, agent) = list_all(agents).await.into_iter().find(|(k, _)| k.blob == blob)?;
    // The link may have ended while an agent waited for an unlock.
    if !shared() {
        return None;
    }
    let answer = gio::spawn_blocking(move || exchange(&agent, &message, AGENT_TIMEOUT)).await.ok()?.ok()?;
    if answer.first() != Some(&SIGN_RESPONSE) {
        return None;
    }
    used(key, purpose);
    Some(answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn string(s: &[u8]) -> Vec<u8> {
        framed(s)
    }

    fn sign_request(data: &[u8]) -> Vec<u8> {
        [&[SIGN_REQUEST][..], &string(b"blob"), &string(data), &[0, 0, 0, 0]].concat()
    }

    #[test]
    fn says_what_a_signature_is_for() {
        let sign_in = [&string(b"session")[..], &[50], &string(b"git"), &string(b"ssh-connection"), &string(b"publickey")].concat();
        let commit = [&b"SSHSIG"[..], &string(b"git"), &string(b"")].concat();
        for (data, purpose) in [
            (sign_in.as_slice(), Purpose::SignIn("git".into())),
            (&commit, Purpose::Signature("git".into())),
            (b"anything", Purpose::Unknown),
            (b"", Purpose::Unknown),
            (b"SSHSIG", Purpose::Unknown),
        ] {
            assert_eq!(parse_sign_request(&sign_request(data)), Some((b"blob".to_vec(), purpose)));
        }
    }

    #[test]
    fn refuses_what_it_cant_read() {
        let good = sign_request(b"data");
        for end in 0..good.len() {
            assert_eq!(parse_sign_request(&good[..end]), None, "{end}");
        }
        assert_eq!(parse_sign_request(&[&good[..], &[0]].concat()), None);
        assert_eq!(parse_sign_request(&[SIGN_REQUEST, 255, 255, 255, 255]), None);
        // Removing every key.
        assert_eq!(parse_sign_request(&[19]), None);
        assert_eq!(parse_keys(&[IDENTITIES_ANSWER, 255, 255, 255, 255]), None);
    }

    #[test]
    fn lists_what_it_reads() {
        let key = |n: &str| Key { blob: n.as_bytes().to_vec(), name: format!("{n} key") };
        let keys = [(key("a"), PathBuf::new()), (key("b"), PathBuf::new())];
        assert_eq!(parse_keys(&keys_answer(&keys)), Some(vec![key("a"), key("b")]));
        assert_eq!(parse_keys(&keys_answer(&[])), Some(vec![]));
    }

    #[test]
    fn shows_names_without_tricks() {
        assert_eq!(shown("a\n\nb\u{202e}c\u{1b}[0m".as_bytes()), "abc[0m");
        assert_eq!(shown(&[b'x'; 500]).len(), 64);
    }
}
