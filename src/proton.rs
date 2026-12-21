//! Signing in to Proton Pass without a terminal: runs `pass-cli login` (its
//! web login), opens the sign-in page it prints, and waits while the user
//! signs in in their browser.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::managers;

type Done = Box<dyn FnOnce(bool)>;

/// Asks to sign in to Proton Pass, then calls `done` with whether it
/// worked. Errors are shown here; cancelling is not an error.
pub fn sign_in(parent: &impl IsA<gtk::Widget>, done: impl FnOnce(bool) + 'static) {
    let parent = parent.clone().upcast::<gtk::Widget>();
    let tool = match managers::pass_cli() {
        Ok(tool) => tool,
        Err(e) => return show_error(&parent, &e, done),
    };
    let launcher = gio::SubprocessLauncher::new(gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_MERGE);
    // pass-cli would open the page itself if it found xdg-open; PlainRDP
    // opens it instead (through the desktop portal where there is one), so
    // it opens once.
    launcher.setenv("PATH", "/nonexistent", true);
    launcher.setenv("NO_COLOR", "1", true);
    let process = match launcher.spawn(&[tool.as_os_str(), std::ffi::OsStr::new("login")]) {
        Ok(p) => p,
        Err(e) => return show_error(&parent, &format!("Couldn't run the Proton Pass CLI: {e}"), done),
    };

    let link = gtk::LinkButton::builder().label("Open the Sign-In Page Again").visible(false).build();
    let spinner = adw::Spinner::builder().width_request(24).height_request(24).build();
    let extra = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).halign(gtk::Align::Center).build();
    extra.append(&spinner);
    extra.append(&link);
    let dialog = adw::AlertDialog::builder()
        .heading("Sign In to Proton Pass")
        .body("Sign in to your Proton account in your browser. PlainRDP carries on when you're done.")
        .extra_child(&extra)
        .close_response("cancel")
        .build();
    dialog.add_response("cancel", "Cancel");

    let finished = Rc::new(Cell::new(false));
    let output = Rc::new(RefCell::new(String::new()));
    let done: Rc<RefCell<Option<Done>>> = Rc::new(RefCell::new(Some(Box::new(done))));
    {
        let (finished, process, done) = (finished.clone(), process.clone(), done.clone());
        dialog.connect_response(Some("cancel"), move |_, _| {
            if !finished.replace(true) {
                process.force_exit();
                if let Some(f) = done.borrow_mut().take() {
                    f(false);
                }
            }
        });
    }
    dialog.present(Some(&parent));

    // Read what it prints: the sign-in page's address, and any error.
    if let Some(stdout) = process.stdout_pipe() {
        let lines = gio::DataInputStream::new(&stdout);
        let (output, link, parent) = (output.clone(), link.clone(), parent.clone());
        glib::spawn_future_local(async move {
            let mut opened = false;
            while let Ok(Some(line)) = lines.read_line_utf8_future(glib::Priority::DEFAULT).await {
                let line = strip_ansi(&line);
                if !opened && let Some(url) = sign_in_url(&line) {
                    opened = true;
                    link.set_uri(&url);
                    link.set_visible(true);
                    let window = parent.root().and_downcast::<gtk::Window>();
                    gtk::UriLauncher::new(&url).launch(window.as_ref(), gio::Cancellable::NONE, |_| {});
                } else {
                    output.borrow_mut().push_str(&line);
                    output.borrow_mut().push('\n');
                }
            }
        });
    }

    let wait = process.clone();
    wait.wait_async(gio::Cancellable::NONE, move |_| {
        if finished.replace(true) {
            return;
        }
        dialog.force_close();
        let ok = process.has_exited() && process.exit_status() == 0;
        let Some(f) = done.borrow_mut().take() else { return };
        if ok {
            f(true);
        } else {
            let text = output.borrow();
            let last = text.lines().rev().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
            let reason = last.strip_prefix("Error:").unwrap_or(last).trim();
            let message = if reason.is_empty() {
                "Signing in to Proton Pass didn't finish.".to_string()
            } else {
                format!("Signing in to Proton Pass didn't finish: {reason}")
            };
            show_error(&parent, &message, f);
        }
    });
}

fn show_error(parent: &gtk::Widget, message: &str, done: impl FnOnce(bool) + 'static) {
    let dialog = adw::AlertDialog::builder().heading("Couldn't Sign In to Proton Pass").body(message).build();
    dialog.add_response("close", "Close");
    let done = RefCell::new(Some(done));
    dialog.connect_response(None, move |_, _| {
        if let Some(f) = done.borrow_mut().take() {
            f(false);
        }
    });
    dialog.present(Some(parent));
}

/// The sign-in page's address, if the line is it.
fn sign_in_url(line: &str) -> Option<String> {
    let start = line.find("https://")?;
    let url = line[start..].split_whitespace().next()?;
    url.starts_with("https://account.proton.me/").then(|| url.to_string())
}

/// Takes out terminal colour codes.
fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_sign_in_page() {
        assert_eq!(
            sign_in_url("https://account.proton.me/desktop/login?a=b#c").as_deref(),
            Some("https://account.proton.me/desktop/login?a=b#c")
        );
        assert_eq!(
            sign_in_url("7Could not open the browser automatically. Please go to https://account.proton.me/x to contact us").as_deref(),
            Some("https://account.proton.me/x")
        );
        // Only Proton's own sign-in page is opened.
        assert_eq!(sign_in_url("https://example.com/phish"), None);
        assert_eq!(sign_in_url("Waiting for authentication to complete..."), None);
    }

    #[test]
    fn strips_colours() {
        assert_eq!(strip_ansi("\u{1b}[31mERROR\u{1b}[0m Error: no"), "ERROR Error: no");
    }
}
