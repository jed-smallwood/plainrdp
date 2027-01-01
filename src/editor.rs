//! The connection editor: one dialog with General, Display, Devices and
//! Advanced tabs.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::avatar;
use crate::credentials;
use crate::managers::{self, Manager};
use crate::profile::{self, Audio, CertPolicy, Client, DesktopLogin, Network, PALETTE, Profile, ScreenMode};

const SIZES: &[(u32, u32)] = &[(1280, 720), (1600, 900), (1920, 1080), (2560, 1440)];

fn combo(title: &str, items: &[&str], selected: u32) -> adw::ComboRow {
    let row = adw::ComboRow::builder()
        .title(title)
        .model(&gtk::StringList::new(items))
        .build();
    row.set_selected(selected);
    row
}

fn switch(title: &str, subtitle: &str, active: bool) -> adw::SwitchRow {
    adw::SwitchRow::builder()
        .title(title)
        .subtitle(subtitle)
        .active(active)
        .build()
}

fn entry(title: &str, text: &str) -> adw::EntryRow {
    adw::EntryRow::builder().title(title).text(text).build()
}

fn group(title: &str, description: &str, rows: &[&gtk::Widget]) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder().title(title).description(description).build();
    for row in rows {
        group.add(*row);
    }
    group
}

fn page(groups: &[adw::PreferencesGroup]) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::new();
    for g in groups {
        page.add(g);
    }
    page
}

/// The passwords typed in the editor, for the keyring.
pub struct Passwords {
    /// The sign-in password; empty means "ask each time".
    pub sign_in: String,
    /// The desktop login's password, when the connection has its own.
    pub desktop: String,
}

/// Opens the editor. `on_save` receives the edited profile and its
/// passwords.
pub fn open(
    parent: &impl IsA<gtk::Widget>,
    original: Profile,
    title: &str,
    on_save: impl Fn(Profile, Passwords) + 'static,
) {
    let p = &original;

    // General
    let name = entry("Name", &p.name);
    let host = entry("Computer", &p.host);
    let user = entry("Username", &p.display_user());
    let password = adw::PasswordEntryRow::builder().title("Password").build();
    if p.password_ref.is_empty()
        && let Some(stored) = credentials::lookup(p)
    {
        password.set_text(&stored);
    }
    let looks = AvatarPicker::new(p, &name);

    // Where the sign-in's password comes from: the keyring, or an item in a
    // password manager (which can give the username too).
    let source = combo(
        "Password From",
        &["Keyring", "1Password", "Proton Pass"],
        manager_index(Manager::of(&p.password_ref)),
    );
    let item = ItemPicker::new(&p.password_ref);
    let update_sign_in_rows = {
        let (source, password, item) = (source.clone(), password.clone(), item.clone());
        move || {
            let manager = manager_at(source.selected());
            password.set_visible(manager.is_none());
            item.show(manager);
        }
    };
    update_sign_in_rows();
    source.connect_selected_notify(move |_| update_sign_in_rows());

    // Desktop login: typed into a login screen inside the remote desktop.
    let desktop_source = combo(
        "Desktop Login",
        &["None", "Username and Password", "1Password Item", "Proton Pass Item"],
        match &p.desktop_login {
            DesktopLogin::None => 0,
            DesktopLogin::Own => 1,
            DesktopLogin::Manager(r) => 1 + manager_index(Manager::of(r)),
        },
    );
    let desktop_item = ItemPicker::new(match &p.desktop_login {
        DesktopLogin::Manager(r) => r,
        _ => "",
    });
    let desktop_user = entry("Username", &p.desktop_user);
    let desktop_password = adw::PasswordEntryRow::builder().title("Password").build();
    if p.desktop_login == DesktopLogin::Own
        && let Some(stored) = credentials::desktop_password(&p.id)
    {
        desktop_password.set_text(&stored);
    }
    // On by default: GNOME's login screen lists users. A saved login keeps
    // its choice.
    let password_only = switch(
        "Type the Password Only",
        "For login screens that list users",
        p.desktop_login == DesktopLogin::None || p.desktop_password_only,
    );
    let update_desktop_rows = {
        let (source, user, password, only, item) =
            (desktop_source.clone(), desktop_user.clone(), desktop_password.clone(), password_only.clone(), desktop_item.clone());
        move || {
            let chosen = source.selected();
            let manager = chosen.checked_sub(1).and_then(manager_at);
            password.set_visible(chosen == 1);
            item.show(manager);
            only.set_visible(chosen > 0);
            user.set_visible(chosen > 0 && !only.is_active());
            // From an item, this is only for an item with no username.
            user.set_title(if manager.is_some() { "Username (If the Item Has None)" } else { "Username" });
        }
    };
    update_desktop_rows();
    let u = update_desktop_rows.clone();
    desktop_source.connect_selected_notify(move |_| u());
    password_only.connect_active_notify(move |_| update_desktop_rows());
    let desktop_note =
        "Typed into a login screen inside the remote desktop, such as GNOME's, with Type Desktop Login in the tab's menu or Ctrl+Alt+L.";
    let sign_in_note = "Use DOMAIN\\user for domain accounts. Passwords are kept in your keyring; leave it empty to be asked each time. \
                        A 1Password or Proton Pass item gives the username too, if it has one.";
    let sign_in_group = group(
        "Sign In",
        sign_in_note,
        &[source.upcast_ref(), user.upcast_ref(), password.upcast_ref(), item.row.upcast_ref()],
    );
    let desktop_group = group(
        "Desktop Login",
        desktop_note,
        &[
            desktop_source.upcast_ref(),
            password_only.upcast_ref(),
            desktop_user.upcast_ref(),
            desktop_password.upcast_ref(),
            desktop_item.row.upcast_ref(),
        ],
    );

    let general = page(&[
        looks.group.clone(),
        group("Connection", "", &[name.upcast_ref(), host.upcast_ref()]),
        sign_in_group.clone(),
        desktop_group.clone(),
    ]);

    // Display
    let in_tab = switch(
        "Open in a Tab",
        "Show the session in PlainRDP's window. Turn off to use FreeRDP's own window.",
        !p.separate_window,
    );
    let mode = combo(
        "Mode",
        &["Window", "Full Screen", "Full Screen on All Monitors"],
        match p.screen {
            ScreenMode::Window => 0,
            ScreenMode::Fullscreen => 1,
            ScreenMode::AllMonitors => 2,
        },
    );
    let size_labels: Vec<String> = std::iter::once("Automatic".to_string())
        .chain(SIZES.iter().map(|(w, h)| format!("{w} × {h}")))
        .chain(std::iter::once("Custom".to_string()))
        .collect();
    let size_refs: Vec<&str> = size_labels.iter().map(String::as_str).collect();
    let custom_index = SIZES.len() as u32 + 1;
    let size_index = match p.size {
        None => 0,
        Some(s) => SIZES.iter().position(|&x| x == s).map_or(custom_index, |i| i as u32 + 1),
    };
    let size = combo("Window Size", &size_refs, size_index);
    let (w, h) = p.size.unwrap_or((1920, 1080));
    let width = adw::SpinRow::with_range(640.0, 16384.0, 1.0);
    width.set_title("Width");
    width.set_value(w as f64);
    let height = adw::SpinRow::with_range(480.0, 16384.0, 1.0);
    height.set_title("Height");
    height.set_value(h as f64);
    let dynamic = switch(
        "Match Window Size",
        "Change the remote resolution when the window is resized",
        p.dynamic_resolution,
    );
    let bar = switch(
        "Connection Bar",
        "Show a bar at the top in full screen to minimize, leave full screen or disconnect",
        p.connection_bar,
    );
    let depth = combo(
        "Colors",
        &["Best Quality (32-bit)", "True Color (24-bit)", "High Color (16-bit)"],
        match p.color_depth {
            24 => 1,
            16 => 2,
            _ => 0,
        },
    );
    let update_size_rows = {
        let (in_tab, mode, size, width, height, bar) =
            (in_tab.clone(), mode.clone(), size.clone(), width.clone(), height.clone(), bar.clone());
        let dynamic = dynamic.clone();
        move || {
            let tab = in_tab.is_active();
            // A tab is sized like a window, unless it's to fill every monitor.
            let windowed = mode.selected() == 0 || tab && mode.selected() == 1;
            let custom = size.selected() == custom_index;
            size.set_visible(windowed);
            // On all monitors, a tab always matches them.
            dynamic.set_sensitive(!(tab && mode.selected() == 2));
            width.set_visible(windowed && custom);
            height.set_visible(windowed && custom);
            bar.set_visible(!tab);
        }
    };
    update_size_rows();
    let u = update_size_rows.clone();
    mode.connect_selected_notify(move |_| u());
    let u = update_size_rows.clone();
    in_tab.connect_active_notify(move |_| u());
    size.connect_selected_notify(move |_| update_size_rows());
    let display = page(&[group(
        "Display",
        "In a tab, Full Screen opens the session in a window of its own, full screen, or one on each monitor. Ctrl+Alt+Enter leaves or enters full screen (Right Shift+Enter in FreeRDP's SDL window). The connection bar needs FreeRDP's X11 window.",
        &[
            in_tab.upcast_ref(),
            mode.upcast_ref(),
            size.upcast_ref(),
            width.upcast_ref(),
            height.upcast_ref(),
            dynamic.upcast_ref(),
            bar.upcast_ref(),
            depth.upcast_ref(),
        ],
    )]);

    // Devices
    let audio = combo(
        "Remote Audio",
        &["Play on This Computer", "Play on Remote Computer", "Don't Play"],
        match p.audio {
            Audio::Local => 0,
            Audio::Remote => 1,
            Audio::Off => 2,
        },
    );
    let mic = switch("Microphone", "Let the remote computer use your microphone", p.microphone);
    let clipboard = switch("Clipboard", "Copy and paste between computers", p.clipboard);
    let home = switch("Home Folder", "Show your home folder as a drive on the remote computer", p.share_home);
    let printers = switch("Printers", "", p.printers);
    let smartcards = switch("Smart Cards", "", p.smartcards);
    let devices = page(&[
        group("Sound", "", &[audio.upcast_ref(), mic.upcast_ref()]),
        group(
            "Sharing",
            "",
            &[clipboard.upcast_ref(), home.upcast_ref(), printers.upcast_ref(), smartcards.upcast_ref()],
        ),
    ]);

    // Advanced
    let network = combo(
        "Connection Speed",
        &["Detect Automatically", "Local Network", "Broadband", "Slow Connection"],
        match p.network {
            Network::Auto => 0,
            Network::Lan => 1,
            Network::Broadband => 2,
            Network::Modem => 3,
        },
    );
    let gateway = entry("Remote Desktop Gateway", &p.gateway);
    let certs = combo(
        "Server Certificates",
        &["Ask When Unknown or Changed", "Trust on First Connection", "Accept Any (Insecure)"],
        match p.certificates {
            CertPolicy::Ask => 0,
            CertPolicy::TrustFirstUse => 1,
            CertPolicy::Ignore => 2,
        },
    );
    let client = combo(
        "Client",
        &["Automatic", "SDL (Wayland)", "X11"],
        match p.client {
            Client::Auto => 0,
            Client::Sdl => 1,
            Client::X11 => 2,
        },
    );
    client.set_subtitle("Automatic uses X11 for full screen when the connection bar is on, SDL otherwise");
    let extra = entry("Extra Arguments", &p.extra_args);
    let ssh_keys = switch("Use My SSH Keys", "From Proton Pass, 1Password and this computer's SSH agent", p.ssh_keys);
    let ssh_host = entry("SSH Address or Port", &p.ssh_host);
    let ssh_user = entry("SSH Username", &p.ssh_user);
    let ssh_server = group(
        "",
        "Only needed if SSH uses a different address, port or username, such as r2d2:2222 or just 2222.",
        &[ssh_host.upcast_ref(), ssh_user.upcast_ref()],
    );
    ssh_keys.bind_property("active", &ssh_server, "visible").sync_create().build();
    let advanced = page(&[
        group("Network", "Leave the gateway empty to connect directly.", &[network.upcast_ref(), gateway.upcast_ref()]),
        group("Security", "", &[certs.upcast_ref()]),
        group(
            "SSH Keys",
            "While you're connected, Git on a remote Linux computer can use keys from this one. They never leave it, and \
             PlainRDP says when one is used. Needs an SSH server there, and a session in a tab.",
            &[ssh_keys.upcast_ref()],
        ),
        ssh_server,
        group(
            "FreeRDP",
            "Additional command-line options passed to FreeRDP, such as -wallpaper.",
            &[client.upcast_ref(), extra.upcast_ref()],
        ),
    ]);

    // Keep the name in step with the computer until the user names it.
    let follows = Rc::new(Cell::new(p.name.is_empty() || p.name == p.host));
    let syncing = Rc::new(Cell::new(false));
    {
        let (follows, syncing) = (follows.clone(), syncing.clone());
        name.connect_changed(move |_| {
            if !syncing.get() {
                follows.set(false);
            }
        });
    }

    // Dialog chrome
    let stack = adw::ViewStack::new();
    stack.add_titled(&general, Some("general"), "General");
    stack.add_titled(&display, Some("display"), "Display");
    stack.add_titled(&devices, Some("devices"), "Devices");
    stack.add_titled(&advanced, Some("advanced"), "Advanced");

    let switcher = adw::InlineViewSwitcher::builder()
        .stack(&stack)
        .homogeneous(true)
        .margin_start(12)
        .margin_end(12)
        .margin_bottom(6)
        .build();

    let cancel = gtk::Button::with_label("Cancel");
    let save = gtk::Button::builder()
        .label("Save")
        .css_classes(["suggested-action"])
        .sensitive(!p.host.trim().is_empty())
        .build();
    let header = adw::HeaderBar::builder()
        .show_start_title_buttons(false)
        .show_end_title_buttons(false)
        .build();
    header.pack_start(&cancel);
    header.pack_end(&save);

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.add_top_bar(&switcher);
    toolbar.set_content(Some(&stack));

    let dialog = adw::Dialog::builder()
        .title(title)
        .content_width(560)
        .content_height(640)
        .child(&toolbar)
        .default_widget(&save)
        .build();

    {
        let (save, name, follows, syncing) = (save.clone(), name.clone(), follows.clone(), syncing.clone());
        host.connect_changed(move |host| {
            save.set_sensitive(!host.text().trim().is_empty());
            if follows.get() {
                syncing.set(true);
                name.set_text(host.text().trim());
                syncing.set(false);
            }
        });
    }
    {
        let dialog = dialog.clone();
        cancel.connect_clicked(move |_| {
            dialog.close();
        });
    }
    {
        let dialog = dialog.clone();
        save.connect_clicked(move |_| {
            let mut p = original.clone();
            p.host = host.text().trim().to_string();
            p.name = match name.text().trim() {
                "" => p.host.clone(),
                n => n.to_string(),
            };
            p.username.clear();
            p.domain.clear();
            p.set_user(&user.text());
            p.screen = match mode.selected() {
                1 => ScreenMode::Fullscreen,
                2 => ScreenMode::AllMonitors,
                _ => ScreenMode::Window,
            };
            p.size = match size.selected() {
                0 => None,
                i if i == custom_index => Some((width.value() as u32, height.value() as u32)),
                i => SIZES.get(i as usize - 1).copied(),
            };
            p.dynamic_resolution = dynamic.is_active();
            p.connection_bar = bar.is_active();
            p.separate_window = !in_tab.is_active();
            p.color_depth = [32, 24, 16][depth.selected().min(2) as usize];
            p.audio = [Audio::Local, Audio::Remote, Audio::Off][audio.selected().min(2) as usize];
            p.microphone = mic.is_active();
            p.clipboard = clipboard.is_active();
            p.share_home = home.is_active();
            p.printers = printers.is_active();
            p.smartcards = smartcards.is_active();
            p.ssh_keys = ssh_keys.is_active();
            p.ssh_host = ssh_host.text().trim().to_string();
            p.ssh_user = ssh_user.text().trim().to_string();
            p.network = [Network::Auto, Network::Lan, Network::Broadband, Network::Modem][network.selected().min(3) as usize];
            p.gateway = gateway.text().trim().to_string();
            p.certificates =
                [CertPolicy::Ask, CertPolicy::TrustFirstUse, CertPolicy::Ignore][certs.selected().min(2) as usize];
            p.extra_args = extra.text().trim().to_string();
            p.client = [Client::Auto, Client::Sdl, Client::X11][client.selected().min(2) as usize];

            if shlex::split(&p.extra_args).is_none() {
                stack.set_visible_child_name("advanced");
                extra.add_css_class("error");
                return;
            }
            p.color = looks.color.borrow().clone();
            match &*looks.picture.borrow() {
                Picture::Keep => {}
                Picture::Remove => p.avatar.clear(),
                Picture::Set(path) => match profile::store_avatar(path) {
                    Ok(file) => p.avatar = file,
                    Err(e) => {
                        stack.set_visible_child_name("general");
                        looks.group.set_description(Some(&e));
                        return;
                    }
                },
            }
            // A password manager item must at least look like one.
            let sign_in_manager = manager_at(source.selected());
            p.password_ref = match item.reference(sign_in_manager) {
                Ok(r) => r,
                Err(e) => {
                    stack.set_visible_child_name("general");
                    sign_in_group.set_description(Some(&e));
                    return;
                }
            };
            p.desktop_login = match desktop_source.selected() {
                0 => DesktopLogin::None,
                1 => DesktopLogin::Own,
                i => match desktop_item.reference(manager_at(i - 1)) {
                    Ok(r) => DesktopLogin::Manager(r),
                    Err(e) => {
                        stack.set_visible_child_name("general");
                        desktop_group.set_description(Some(&e));
                        return;
                    }
                },
            };
            p.desktop_user = desktop_user.text().trim().to_string();
            p.desktop_password_only = password_only.is_active();
            if p.desktop_login == DesktopLogin::None {
                p.desktop_user.clear();
                p.desktop_password_only = false;
            }
            let desktop = if p.desktop_login == DesktopLogin::Own { desktop_password.text().into() } else { String::new() };
            let sign_in = if sign_in_manager.is_none() { password.text().into() } else { String::new() };
            on_save(p, Passwords { sign_in, desktop });
            dialog.close();
        });
    }

    dialog.present(Some(parent));
}

/// The position of a password source in the editor's lists, after the first
/// entry (keyring, or own username and password).
fn manager_index(manager: Option<Manager>) -> u32 {
    manager.and_then(|m| Manager::ALL.iter().position(|x| *x == m)).map_or(0, |i| i as u32 + 1)
}

/// The password manager at a list position (0 is neither).
fn manager_at(index: u32) -> Option<Manager> {
    index.checked_sub(1).and_then(|i| Manager::ALL.get(i as usize).copied())
}

/// A field for a password manager item's reference, with a Choose… button
/// that lists the manager's login items.
#[derive(Clone)]
struct ItemPicker {
    row: adw::EntryRow,
    manager: Rc<Cell<Manager>>,
}

impl ItemPicker {
    fn new(reference: &str) -> Self {
        let row = adw::EntryRow::builder().title("Item").text(reference).build();
        let manager = Rc::new(Cell::new(Manager::of(reference).unwrap_or(Manager::OnePassword)));
        let choose = gtk::Button::builder().label("Choose…").valign(gtk::Align::Center).build();
        let popover = gtk::Popover::builder().build();
        popover.set_parent(&choose);
        choose.connect_destroy({
            let popover = popover.clone();
            move |_| popover.unparent()
        });
        row.add_suffix(&choose);
        row.connect_changed(|row| row.remove_css_class("error"));
        let (r, m) = (row.clone(), manager.clone());
        choose.connect_clicked(move |button| {
            let manager = m.get();
            button.set_sensitive(false);
            button.set_label(&format!("Asking {}…", manager.name()));
            let (button, popover, row) = (button.clone(), popover.clone(), r.clone());
            glib::spawn_future_local(async move {
                let result = gio::spawn_blocking(move || managers::list_items(manager))
                    .await
                    .unwrap_or_else(|_| Err(format!("Asking {} failed.", manager.name())));
                button.set_sensitive(true);
                button.set_label("Choose…");
                // Signed out of Proton Pass: sign in here, then list again.
                if let Err(e) = &result
                    && managers::needs_proton_sign_in(e)
                {
                    let again = button.clone();
                    crate::proton::sign_in(&button, move |ok| {
                        if ok {
                            again.emit_clicked();
                        }
                    });
                    return;
                }
                popover.set_child(Some(&item_list(manager, result, &row, &popover)));
                popover.popup();
            });
        });
        Self { row, manager }
    }

    /// Shows the field for `manager`, or hides it for none.
    fn show(&self, manager: Option<Manager>) {
        self.row.set_visible(manager.is_some());
        if let Some(m) = manager {
            self.manager.set(m);
            self.row.set_title(&format!("{} Item", m.name()));
        }
    }

    /// The reference to save: empty for no manager, else the field if it's
    /// a reference to that manager.
    fn reference(&self, manager: Option<Manager>) -> Result<String, String> {
        let Some(manager) = manager else { return Ok(String::new()) };
        let text = self.row.text().trim().to_string();
        manager.check(&text).map(|()| text).inspect_err(|_| self.row.add_css_class("error"))
    }
}

/// What the Choose… button shows: the items, or why there are none.
fn item_list(
    manager: Manager,
    result: Result<Vec<managers::VaultItem>, String>,
    row: &adw::EntryRow,
    popover: &gtk::Popover,
) -> gtk::Widget {
    let message = |text: &str| -> gtk::Widget {
        gtk::Label::builder()
            .label(text)
            .wrap(true)
            .max_width_chars(40)
            .margin_top(8)
            .margin_bottom(8)
            .margin_start(8)
            .margin_end(8)
            .build()
            .upcast()
    };
    let items = match result {
        Err(e) => return message(&e),
        Ok(items) if items.is_empty() => return message(&format!("No login items found in {}.", manager.name())),
        Ok(items) => items,
    };
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["navigation-sidebar"]).build();
    for item in &items {
        let label = gtk::Label::builder().label(&item.title).xalign(0.0).build();
        let vault = gtk::Label::builder().label(&item.vault).xalign(0.0).css_classes(["dim-label", "caption"]).build();
        let text = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        text.append(&label);
        text.append(&vault);
        list.append(&gtk::ListBoxRow::builder().child(&text).tooltip_text(&item.reference).build());
    }
    let (row, popover) = (row.clone(), popover.clone());
    list.connect_row_activated(move |_, r| {
        if let Some(item) = items.get(r.index() as usize) {
            row.set_text(&item.reference);
        }
        popover.popdown();
    });
    gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(360)
        .min_content_width(260)
        .child(&list)
        .build()
        .upcast()
}

/// What the editor does with the avatar picture on Save.
enum Picture {
    Keep,
    Remove,
    Set(PathBuf),
}

/// The Avatar group: a preview, Choose Picture and Remove, and the colour
/// swatches.
struct AvatarPicker {
    group: adw::PreferencesGroup,
    color: RefCell<String>,
    picture: RefCell<Picture>,
    preview: gtk::Box,
    swatches: RefCell<Vec<(String, gtk::Button)>>,
    remove: gtk::Button,
    name: adw::EntryRow,
    original: Profile,
}

impl AvatarPicker {
    fn new(p: &Profile, name: &adw::EntryRow) -> Rc<Self> {
        let preview = gtk::Box::builder().valign(gtk::Align::Center).build();
        let choose = gtk::Button::with_label("Choose Picture…");
        let remove = gtk::Button::with_label("Remove Picture");
        let buttons = gtk::Box::builder().spacing(8).build();
        buttons.append(&choose);
        buttons.append(&remove);
        let swatch_row = gtk::Box::builder().spacing(2).build();
        let right = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).valign(gtk::Align::Center).build();
        right.append(&buttons);
        right.append(&swatch_row);
        let line = gtk::Box::builder().spacing(16).margin_top(4).margin_bottom(4).build();
        line.append(&preview);
        line.append(&right);
        let group = adw::PreferencesGroup::builder()
            .title("Avatar")
            .description("A picture, or initials on a colour. The colour is used without a picture too.")
            .build();
        group.add(&line);

        let this = Rc::new(Self {
            group,
            color: RefCell::new(p.color.clone()),
            picture: RefCell::new(Picture::Keep),
            preview,
            swatches: RefCell::new(Vec::new()),
            remove: remove.clone(),
            name: name.clone(),
            original: p.clone(),
        });

        for (color, _) in PALETTE {
            let b = gtk::Button::builder()
                .child(&avatar::build("", color, None, 18))
                .tooltip_text(*color)
                .css_classes(["flat", "swatch"])
                .build();
            let (weak, c) = (Rc::downgrade(&this), color.to_string());
            b.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    *this.color.borrow_mut() = c.clone();
                    this.refresh();
                }
            });
            swatch_row.append(&b);
            this.swatches.borrow_mut().push((color.to_string(), b));
        }

        let weak = Rc::downgrade(&this);
        choose.connect_clicked(move |button| {
            let Some(this) = weak.upgrade() else { return };
            let filter = gtk::FileFilter::new();
            filter.set_name(Some("Pictures"));
            filter.add_pixbuf_formats();
            let filters = gio::ListStore::new::<gtk::FileFilter>();
            filters.append(&filter);
            let dialog = gtk::FileDialog::builder().title("Choose a Picture").filters(&filters).build();
            let parent = button.root().and_downcast::<gtk::Window>();
            let weak = Rc::downgrade(&this);
            dialog.open(parent.as_ref(), gio::Cancellable::NONE, move |result| {
                let (Some(this), Ok(file)) = (weak.upgrade(), result) else { return };
                if let Some(path) = file.path() {
                    *this.picture.borrow_mut() = Picture::Set(path);
                    this.refresh();
                }
            });
        });
        let weak = Rc::downgrade(&this);
        remove.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                *this.picture.borrow_mut() = Picture::Remove;
                this.refresh();
            }
        });
        let weak = Rc::downgrade(&this);
        name.connect_changed(move |_| {
            if let Some(this) = weak.upgrade() {
                this.refresh();
            }
        });
        this.refresh();
        this
    }

    /// Redraws the preview and rings the colour in use.
    fn refresh(&self) {
        let mut p = self.original.clone();
        p.name = self.name.text().trim().to_string();
        p.color = self.color.borrow().clone();
        let picture = match &*self.picture.borrow() {
            Picture::Keep => p.avatar_path(),
            Picture::Remove => None,
            Picture::Set(path) => Some(path.clone()),
        };
        let (color, _) = p.palette_entry();
        while let Some(child) = self.preview.first_child() {
            self.preview.remove(&child);
        }
        self.preview.append(&avatar::build(&p.initials(), color, picture.as_deref(), 56));
        self.remove.set_sensitive(picture.is_some());
        for (name, button) in self.swatches.borrow().iter() {
            if name == color {
                button.add_css_class("chosen");
            } else {
                button.remove_css_class("chosen");
            }
        }
    }
}
