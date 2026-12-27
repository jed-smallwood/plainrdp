//! Use My SSH Keys, in a session's tab: starting it once the session is
//! connected, asking what it needs to know, and saying when a key is used and
//! what went wrong. The session goes on as usual without it. `sshkeys` does the work.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use super::Window;
use crate::credentials;
use crate::managers;
use crate::profile::{DesktopLogin, Profile};
use crate::sshkeys::gate::{Purpose, Used};
use crate::sshkeys::{self, Answer, Ask, Link, Question, agent};

type OpenDialog = Rc<RefCell<Option<adw::AlertDialog>>>;

/// Keys being shared with a session. Dropping it stops.
pub(super) struct Sharing {
    link: Link,
    /// The question on screen, which goes with it.
    dialog: OpenDialog,
}

impl Drop for Sharing {
    fn drop(&mut self) {
        if let Some(dialog) = self.dialog.take() {
            dialog.force_close();
        }
    }
}

/// Asks about sharing keys with one account.
struct Asker {
    window: std::rc::Weak<Window>,
    tab: u64,
    profile: Profile,
    account: String,
    dialog: OpenDialog,
    /// How many saved passwords have been tried.
    tried: Cell<u8>,
    /// A password to remember, once it has worked.
    remember: RefCell<Option<String>>,
}

impl Asker {
    async fn ask(self: Rc<Self>, question: Question) -> Answer {
        match question {
            Question::HostKey(said) => {
                let body = format!(
                    "Sharing your SSH keys uses SSH beside the desktop, and this computer hasn't used it with {} before. Check the fingerprint if you can.\n\n{}",
                    self.profile.name,
                    fingerprint(&said)
                );
                self.confirm("Check the SSH Identity", &body, "Don't Connect", "Trust").await
            }
            Question::Setup => {
                let body = format!(
                    "Git on {} will use this computer's keys while you're connected. For that, PlainRDP adds a file, plainrdp.conf, \
                     to the .ssh folder of {}, and a line for it to the SSH config there.",
                    self.profile.name, self.account
                );
                self.confirm("Set Up SSH Keys?", &body, "Not Now", "Set Up").await
            }
            Question::Password => self.password().await,
            Question::Other(prompt) => self.secret("SSH Sign-In", prompt.trim(), false).await,
        }
    }

    /// A saved SSH password, then the desktop login's, then one asked for.
    async fn password(self: &Rc<Self>) -> Answer {
        if self.tried.get() == 0 {
            self.tried.set(1);
            if let Some(password) = credentials::ssh_password(&self.profile.id, &self.account) {
                return Answer::Text(password);
            }
        }
        if self.tried.get() == 1 {
            self.tried.set(2);
            if self.profile.desktop_login != DesktopLogin::None {
                // A password manager may wait for an unlock.
                let mut p = self.profile.clone();
                p.desktop_password_only = true;
                let found = gio::spawn_blocking(move || credentials::resolve_desktop(&p)).await;
                if let Ok(Ok((_, password))) = found {
                    return Answer::Text(password);
                }
            }
        }
        let again = self.tried.replace(3) == 3;
        let body = if again {
            format!("That didn't work. Enter the password of {}.", self.account)
        } else {
            format!("Enter the password of {} to share your SSH keys with it.", self.account)
        };
        self.secret("Sign In over SSH", &body, !self.profile.id.is_empty()).await
    }

    async fn confirm(&self, heading: &str, body: &str, no: &str, yes: &str) -> Answer {
        let dialog = adw::AlertDialog::builder().heading(heading).body(body).close_response("no").default_response("no").build();
        dialog.add_responses(&[("no", no), ("yes", yes)]);
        dialog.set_response_appearance("yes", adw::ResponseAppearance::Suggested);
        if self.show(dialog).await { Answer::Yes } else { Answer::No }
    }

    async fn secret(&self, heading: &str, body: &str, can_remember: bool) -> Answer {
        let entry = adw::PasswordEntryRow::builder().title("Password").activates_default(true).build();
        let remember = adw::SwitchRow::builder().title("Remember Password").active(can_remember).visible(can_remember).build();
        if !can_remember {
            entry.set_title("Answer");
        }
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
        list.append(&entry);
        list.append(&remember);
        let dialog = adw::AlertDialog::builder()
            .heading(heading)
            .body(body)
            .extra_child(&list)
            .close_response("no")
            .default_response("yes")
            .build();
        dialog.add_responses(&[("no", "Cancel"), ("yes", "Sign In")]);
        dialog.set_response_appearance("yes", adw::ResponseAppearance::Suggested);
        dialog.set_focus(Some(&entry));
        if !self.show(dialog).await {
            return Answer::No;
        }
        let text = entry.text().to_string();
        self.remember.replace((can_remember && remember.is_active()).then(|| text.clone()));
        Answer::Text(text)
    }

    /// Shows a question over the session's tab. Whether it was a yes.
    async fn show(&self, dialog: adw::AlertDialog) -> bool {
        let Some(window) = self.window.upgrade() else { return false };
        let Some(key) = window.key_of_id(self.tab) else { return false };
        let Some(parent) = window.tab_window(&key) else { return false };
        window.select_tab(&key);
        drop(window);
        self.dialog.replace(Some(dialog.clone()));
        let answer = dialog.choose_future(Some(&parent)).await;
        self.dialog.take();
        answer == "yes"
    }
}

/// Says that a key was used.
fn key_used(computer: &str, key: &str, purpose: &Purpose) -> String {
    let key = if key.is_empty() { "a key without a name".to_string() } else { format!("“{key}”") };
    let what = match purpose {
        Purpose::SignIn(user) if user == "git" => "to sign in to a Git server".to_string(),
        Purpose::SignIn(user) => format!("to sign in over SSH as “{user}”"),
        Purpose::Signature(kind) if kind == "git" => "to sign a Git commit or tag".to_string(),
        Purpose::Signature(kind) => format!("to sign something (“{kind}”)"),
        Purpose::Unknown => "to sign something PlainRDP doesn't recognize".to_string(),
    };
    format!("{computer} used {key} {what}")
}

/// The part of ssh's question that identifies the server.
fn fingerprint(said: &str) -> String {
    let lines: Vec<&str> = said.lines().map(str::trim).filter(|l| !l.is_empty() && !l.contains("continue connecting")).collect();
    lines.join("\n")
}

impl Window {
    /// Shares SSH keys with a session that has connected, if its connection
    /// says to.
    pub(super) fn share_keys(self: &Rc<Self>, id: u64) {
        let Some(key) = self.key_of_id(id) else { return };
        // The connection as saved now, in case it was edited meanwhile.
        let Some(p) = self.profile_by_key(&key).or_else(|| self.tab_profile(&key)) else { return };
        if !p.ssh_keys {
            return;
        }
        let sharing = Sharing { link: Link::default(), dialog: OpenDialog::default() };
        let link = sharing.link.handle();
        let dialog = sharing.dialog.clone();
        if let Some(tab) = self.tabs.borrow_mut().get_mut(&key) {
            tab.keys = Some(sharing);
        }
        let window = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result = async {
                let agents = agent::find().await?;
                let wanted = p.clone();
                let target = gio::spawn_blocking(move || sshkeys::target(&wanted))
                    .await
                    .unwrap_or_else(|_| Err("Reading the SSH settings failed.".into()))?;
                let asker = Rc::new(Asker {
                    window: window.clone(),
                    tab: id,
                    profile: p.clone(),
                    account: target.account.clone(),
                    dialog,
                    tried: Cell::new(0),
                    remember: RefCell::default(),
                });
                let ask: Ask = {
                    let asker = asker.clone();
                    Rc::new(move |question| Box::pin(asker.clone().ask(question)))
                };
                let used: Used = {
                    let (window, name) = (window.clone(), p.name.clone());
                    let shown = Rc::new(RefCell::new(None::<adw::Toast>));
                    Rc::new(move |key, purpose| {
                        let Some(this) = window.upgrade() else { return };
                        let text = key_used(&name, &key.name, &purpose);
                        // Git can use a key many times over: say it once
                        // while it's on screen, and don't line others up.
                        if let Some(toast) = shown.take() {
                            if toast.title().as_ref() == Some(&glib::markup_escape_text(&text)) {
                                shown.replace(Some(toast));
                                return;
                            }
                            toast.dismiss();
                        }
                        let toast = this.key_toast(id, &text, None);
                        let weak = Rc::downgrade(&shown);
                        toast.connect_dismissed(move |gone| {
                            let Some(shown) = weak.upgrade() else { return };
                            let current = shown.borrow().as_ref() == Some(gone);
                            if current {
                                shown.take();
                            }
                        });
                        shown.replace(Some(toast));
                    })
                };
                let ready = move |set_up: bool| {
                    let Some(this) = asker.window.upgrade() else { return };
                    if let Some(password) = asker.remember.take()
                        && let Err(e) = credentials::store_ssh_password(&asker.profile.id, &asker.account, &password)
                    {
                        this.key_toast(id, &format!("Couldn't save the SSH password: {e}"), None);
                    }
                    if set_up {
                        this.key_toast(id, &format!("Git on {} can now use your SSH keys", asker.profile.name), None);
                    }
                };
                link.run(target, agents, ask, used, ready).await
            }
            .await;
            let (Err(message), Some(this)) = (result, window.upgrade()) else { return };
            if link.is_stopped() {
                return;
            }
            // Signed out of Proton Pass: sign in here, then try again.
            if managers::needs_proton_sign_in(&message)
                && let Some(parent) = this.key_of_id(id).and_then(|k| this.tab_window(&k))
            {
                let weak = Rc::downgrade(&this);
                crate::proton::sign_in(&parent, move |ok| {
                    if let (true, Some(this)) = (ok, weak.upgrade())
                        && !link.is_stopped()
                    {
                        this.share_keys(id);
                    }
                });
                return;
            }
            this.key_toast(id, &format!("SSH keys aren't shared with {}", p.name), Some(message));
        });
    }

    /// Says something about sharing keys, over the session's tab.
    fn key_toast(self: &Rc<Self>, id: u64, title: &str, details: Option<String>) -> adw::Toast {
        let toast = adw::Toast::builder().title(glib::markup_escape_text(title)).build();
        if let Some(details) = details {
            toast.set_button_label(Some("Why?"));
            toast.set_timeout(10);
            let weak = Rc::downgrade(self);
            toast.connect_button_clicked(move |_| {
                let Some(this) = weak.upgrade() else { return };
                let parent = this.key_of_id(id).and_then(|k| this.tab_window(&k)).unwrap_or_else(|| this.window.clone().upcast());
                let dialog = adw::AlertDialog::builder().heading("SSH Keys Aren't Shared").body(&details).close_response("ok").build();
                dialog.add_response("ok", "OK");
                dialog.present(Some(&parent));
            });
        }
        let page = self.key_of_id(id).and_then(|k| self.tabs.borrow().get(&k).map(|t| t.page.clone()));
        let toasts = page
            .and_then(|p| self.view_of(&p))
            .and_then(|v| v.ancestor(adw::ToastOverlay::static_type()))
            .and_downcast::<adw::ToastOverlay>()
            .unwrap_or_else(|| self.toasts.clone());
        toasts.add_toast(toast.clone());
        toast
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_what_a_key_is_for() {
        let used = |purpose| key_used("r2d2", "GitHub", &purpose);
        assert_eq!(used(Purpose::SignIn("git".into())), "r2d2 used “GitHub” to sign in to a Git server");
        assert!(used(Purpose::SignIn("root".into())).contains("over SSH as “root”"));
        assert!(used(Purpose::Unknown).contains("doesn't recognize"));
    }

    #[test]
    fn keeps_what_identifies_the_server() {
        let said = "The authenticity of host 'dev (192.0.2.1)' can't be established.\nED25519 key fingerprint is: SHA256:abc\n\
                    Are you sure you want to continue connecting (yes/no/[fingerprint])? ";
        assert_eq!(fingerprint(said), "The authenticity of host 'dev (192.0.2.1)' can't be established.\nED25519 key fingerprint is: SHA256:abc");
    }
}
