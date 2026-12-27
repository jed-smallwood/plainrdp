//! What ssh runs to ask something (`SSH_ASKPASS`): PlainRDP itself, with
//! the question as its argument. It passes the question to the app over a
//! private socket and prints the answer.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;

use gtk::glib;
use serde::{Deserialize, Serialize};

/// Names the app's socket. Its being set is what makes this an askpass.
pub const SOCKET_VAR: &str = "PLAINRDP_ASKPASS_SOCKET";

#[derive(Serialize, Deserialize)]
pub struct Asked {
    pub prompt: String,
}

#[derive(Serialize, Deserialize)]
pub struct Reply {
    /// None to give up.
    pub answer: Option<String>,
}

/// Runs as ssh's askpass if that's what this process is for.
pub fn main() -> Option<glib::ExitCode> {
    let socket = std::env::var_os(SOCKET_VAR)?;
    // Notices, such as to touch a security key, want no answer.
    if std::env::var("SSH_ASKPASS_PROMPT").is_ok_and(|p| p == "none") {
        return Some(glib::ExitCode::SUCCESS);
    }
    let prompt = std::env::args().nth(1).unwrap_or_default();
    let answer = UnixStream::connect(socket).and_then(|s| ask(s, prompt));
    Some(match answer {
        Ok(Some(answer)) => {
            println!("{answer}");
            glib::ExitCode::SUCCESS
        }
        _ => glib::ExitCode::FAILURE,
    })
}

fn ask(mut app: UnixStream, prompt: String) -> std::io::Result<Option<String>> {
    let mut line = serde_json::to_string(&Asked { prompt })?;
    line.push('\n');
    app.write_all(line.as_bytes())?;
    let mut reply = String::new();
    BufReader::new(app).read_line(&mut reply)?;
    Ok(serde_json::from_str::<Reply>(&reply)?.answer)
}
