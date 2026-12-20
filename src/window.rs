//! The main window, laid out like PlainRDP for Mac: a sidebar of saved
//! connections (avatars, names and status dots, or avatars only), and a
//! page for the chosen connection that says what it's doing and offers the
//! next step: Connect, Reconnect, Try Again, Show Log.
//!
//! Sessions themselves run in FreeRDP's own windows.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use crate::avatar::{self, Status};
use crate::credentials;
use crate::editor;
use crate::freerdp::{self, Ending, Session};
use crate::profile::{self, Profile};
use crate::prompt;

/// Width of the sidebar when it shows only avatars.
const RAIL_WIDTH: f64 = 64.0;

pub struct Window {
    window: adw::ApplicationWindow,
    toasts: adw::ToastOverlay,
    split: adw::OverlaySplitView,
    quick: gtk::Entry,
    list: gtk::ListBox,
    heading: gtk::Box,
    hint: gtk::Label,
    rail_add: gtk::Button,
    compact_button: gtk::Button,
    title: adw::WindowTitle,
    page: adw::Bin,
    /// The sidebar shows only avatars.
    compact: Cell<bool>,
    /// Session keys of the list's rows, in order.
    row_keys: RefCell<Vec<String>>,
    /// The connection whose page is shown.
    selected: RefCell<Option<String>>,
    /// Set while the list is rebuilt, when its selection signals mean nothing.
    rebuilding: Cell<bool>,
    profiles: RefCell<Vec<Profile>>,
    sessions: RefCell<HashMap<String, Session>>,
    /// How each saved connection's last session ended, until it's
    /// dismissed or connected again.
    endings: RefCell<HashMap<String, Ending>>,
}

/// Identifies a session so a connection can't be opened twice at once.
fn session_key(p: &Profile) -> String {
    match &p.path {
        Some(path) => path.display().to_string(),
        None => format!("quick:{}", p.host.to_lowercase()),
    }
}

fn same_account(a: &Profile, b: &Profile) -> bool {
    a.host == b.host && a.username == b.username && a.domain == b.domain
}

/// Remembers whether the sidebar shows only avatars.
fn compact_flag() -> PathBuf {
    glib::user_config_dir().join("plainrdp").join("compact-sidebar")
}

fn host_line(p: &Profile) -> String {
    match p.display_user() {
        u if u.is_empty() => p.host.clone(),
        u => format!("{} · {u}", p.host),
    }
}

fn flat_icon_button(icon: &str, tip: &str) -> gtk::Button {
    gtk::Button::builder()
        .icon_name(icon)
        .tooltip_text(tip)
        .css_classes(["flat"])
        .valign(gtk::Align::Center)
        .build()
}

impl Window {
    pub fn new(app: &adw::Application) -> Rc<Self> {
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("PlainRDP")
            .default_width(960)
            .default_height(640)
            .width_request(360)
            .height_request(320)
            .build();

        // -- Sidebar ----------------------------------------------------------

        let menu = gio::Menu::new();
        let first = gio::Menu::new();
        first.append(Some("_New Connection…"), Some("win.new"));
        first.append(Some("_Import .rdp File…"), Some("win.import"));
        menu.append_section(None, &first);
        let second = gio::Menu::new();
        second.append(Some("Show Only _Avatars"), Some("win.compact"));
        second.append(Some("_About PlainRDP"), Some("win.about"));
        menu.append_section(None, &second);
        let menu_button = gtk::MenuButton::builder()
            .icon_name("open-menu-symbolic")
            .tooltip_text("Main Menu")
            .menu_model(&menu)
            .primary(true)
            .build();
        let sidebar_header = adw::HeaderBar::builder().title_widget(&gtk::Box::new(gtk::Orientation::Horizontal, 0)).build();
        sidebar_header.pack_end(&menu_button);

        let quick = gtk::Entry::builder()
            .placeholder_text("Quick Connect")
            .tooltip_text("Type a computer name or address and press Enter (Ctrl+L)")
            .primary_icon_name("network-server-symbolic")
            .input_purpose(gtk::InputPurpose::Url)
            .margin_start(12)
            .margin_end(12)
            .margin_top(6)
            .build();

        let heading = gtk::Box::builder().margin_start(18).margin_end(10).margin_top(14).margin_bottom(2).build();
        heading.append(
            &gtk::Label::builder()
                .label("Connections")
                .xalign(0.0)
                .hexpand(true)
                .css_classes(["sidebar-heading"])
                .build(),
        );
        let add = flat_icon_button("list-add-symbolic", "New Connection");
        add.set_action_name(Some("win.new"));
        heading.append(&add);

        let rail_add = flat_icon_button("list-add-symbolic", "New Connection");
        rail_add.set_action_name(Some("win.new"));
        rail_add.set_halign(gtk::Align::Center);
        rail_add.set_margin_top(6);

        let hint = gtk::Label::builder()
            .label("No saved connections yet. Click + to add one.")
            .wrap(true)
            .xalign(0.0)
            .margin_start(18)
            .margin_end(18)
            .margin_top(6)
            .css_classes(["dim-label", "caption"])
            .build();

        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::Single)
            .css_classes(["navigation-sidebar"])
            .build();

        let sidebar_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        for w in [quick.upcast_ref::<gtk::Widget>(), heading.upcast_ref(), rail_add.upcast_ref(), hint.upcast_ref(), list.upcast_ref()] {
            sidebar_box.append(w);
        }
        let sidebar_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&sidebar_box)
            .build();

        let compact_button = flat_icon_button("pan-start-symbolic", "Show Only Avatars");
        compact_button.set_action_name(Some("win.compact"));
        compact_button.set_margin_start(6);
        compact_button.set_margin_bottom(6);
        compact_button.set_margin_top(6);
        let footer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        footer.append(&compact_button);

        let sidebar = adw::ToolbarView::new();
        sidebar.add_top_bar(&sidebar_header);
        sidebar.set_content(Some(&sidebar_scroll));
        sidebar.add_bottom_bar(&footer);

        // -- Content ----------------------------------------------------------

        let title = adw::WindowTitle::new("PlainRDP", "");
        let toggle = gtk::ToggleButton::builder()
            .icon_name("sidebar-show-symbolic")
            .tooltip_text("Show Sidebar (F9)")
            .build();
        let content_header = adw::HeaderBar::builder().title_widget(&title).build();
        content_header.pack_start(&toggle);
        let page = adw::Bin::builder().vexpand(true).hexpand(true).build();
        let page_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&page)
            .build();
        let content = adw::ToolbarView::new();
        content.add_top_bar(&content_header);
        content.set_content(Some(&page_scroll));
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&content));

        let split = adw::OverlaySplitView::builder()
            .sidebar(&sidebar)
            .content(&toasts)
            .min_sidebar_width(220.0)
            .max_sidebar_width(320.0)
            .sidebar_width_fraction(0.28)
            .build();
        split.bind_property("show-sidebar", &toggle, "active").bidirectional().sync_create().build();
        window.set_content(Some(&split));

        // Narrow windows show the sidebar over the page.
        let narrow = adw::Breakpoint::new(adw::BreakpointCondition::parse("max-width: 560sp").expect("valid condition"));
        narrow.add_setter(&split, "collapsed", Some(&true.to_value()));
        window.add_breakpoint(narrow);

        let this = Rc::new(Self {
            window,
            toasts,
            split,
            quick,
            list,
            heading,
            hint,
            rail_add,
            compact_button,
            title,
            page,
            compact: Cell::new(compact_flag().exists()),
            row_keys: RefCell::new(Vec::new()),
            selected: RefCell::new(None),
            rebuilding: Cell::new(false),
            profiles: RefCell::new(Vec::new()),
            sessions: RefCell::new(HashMap::new()),
            endings: RefCell::new(HashMap::new()),
        });
        this.setup_actions(app);
        this.setup_list();
        this.apply_sidebar_mode();
        this.reload();

        // Closing the window leaves running sessions open; the app keeps
        // going in the background until the last one ends.
        let weak = Rc::downgrade(&this);
        this.window.connect_close_request(move |window| match weak.upgrade() {
            Some(this) if !this.sessions.borrow().is_empty() => {
                window.set_visible(false);
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        });
        #[cfg(debug_assertions)]
        this.debug_hooks();
        this
    }

    /// Debug builds only, for checking the UI: `PLAINRDP_SELECT=<name>`
    /// shows a connection's page, `PLAINRDP_EDIT=<name>` opens its editor,
    /// and `PLAINRDP_SNAPSHOT_DIR=<dir>` writes the window to `<dir>/N.png`
    /// every 2 s.
    #[cfg(debug_assertions)]
    fn debug_hooks(self: &Rc<Self>) {
        let find = |var: &str| {
            let name = std::env::var(var).ok()?;
            self.profiles.borrow().iter().find(|p| p.name == name).cloned()
        };
        if let Some(p) = find("PLAINRDP_SELECT") {
            self.select_key(&session_key(&p));
        }
        if let Some(p) = find("PLAINRDP_EDIT") {
            self.edit(p, false);
        }
        if let Some(dir) = std::env::var_os("PLAINRDP_SNAPSHOT_DIR") {
            snapshot_loop(self.window.clone(), PathBuf::from(dir), 1);
        }
    }

    pub fn present(&self) {
        self.window.present();
    }

    fn setup_actions(self: &Rc<Self>, app: &adw::Application) {
        let add = |name: &str, f: fn(&Rc<Self>)| {
            let action = gio::SimpleAction::new(name, None);
            let weak = Rc::downgrade(self);
            action.connect_activate(move |_, _| {
                if let Some(this) = weak.upgrade() {
                    f(&this);
                }
            });
            self.window.add_action(&action);
        };
        add("new", |this| {
            let p = Profile::default();
            this.edit(p, true)
        });
        add("import", |this| this.import());
        add("about", |this| this.about());
        add("compact", |this| this.toggle_compact());
        add("toggle-sidebar", |this| this.split.set_show_sidebar(!this.split.shows_sidebar()));
        add("focus-quick", |this| {
            if this.compact.get() {
                this.toggle_compact();
            }
            this.split.set_show_sidebar(true);
            this.quick.grab_focus();
        });

        app.set_accels_for_action("win.new", &["<Control>n"]);
        app.set_accels_for_action("win.import", &["<Control>o"]);
        app.set_accels_for_action("win.focus-quick", &["<Control>l"]);
        app.set_accels_for_action("win.toggle-sidebar", &["F9"]);
        app.set_accels_for_action("window.close", &["<Control>w"]);

        let weak = Rc::downgrade(self);
        self.quick.connect_activate(move |_| {
            if let Some(this) = weak.upgrade() {
                this.quick_connect();
            }
        });
    }

    fn setup_list(self: &Rc<Self>) {
        // Moving through the list shows each connection's page.
        let weak = Rc::downgrade(self);
        self.list.connect_row_selected(move |_, row| {
            let Some(this) = weak.upgrade() else { return };
            if this.rebuilding.get() {
                return;
            }
            let key = row.and_then(|r| this.row_keys.borrow().get(r.index() as usize).cloned());
            *this.selected.borrow_mut() = key;
            this.show_page();
        });
        // Clicking (or Enter on) a connection connects, as on the Mac.
        let weak = Rc::downgrade(self);
        self.list.connect_row_activated(move |_, row| {
            let Some(this) = weak.upgrade() else { return };
            let Some(key) = this.row_keys.borrow().get(row.index() as usize).cloned() else { return };
            if this.split.is_collapsed() {
                this.split.set_show_sidebar(false);
            }
            if let Some(p) = this.profile_by_key(&key) {
                this.connect(p);
            }
        });
    }

    // -- Sidebar --------------------------------------------------------------

    fn reload(self: &Rc<Self>) {
        *self.profiles.borrow_mut() = profile::load_all();
        self.rebuild_rows();
    }

    fn profile_by_key(&self, key: &str) -> Option<Profile> {
        self.profiles.borrow().iter().find(|p| session_key(p) == key).cloned()
    }

    fn status_of(&self, key: &str) -> Option<Status> {
        if self.sessions.borrow().contains_key(key) {
            return Some(Status::Open);
        }
        self.endings.borrow().get(key).map(|e| match e {
            Ending::Error { .. } => Status::Error,
            _ => Status::Ended,
        })
    }

    /// Rebuilds the list, then the page, keeping the selection.
    fn rebuild_rows(self: &Rc<Self>) {
        self.rebuilding.set(true);
        self.list.remove_all();
        let profiles = self.profiles.borrow().clone();
        let keys: Vec<String> = profiles.iter().map(session_key).collect();
        for p in &profiles {
            self.list.append(&self.build_row(p));
        }
        let selected = self.selected.borrow().clone().filter(|k| keys.contains(k));
        if let Some(i) = selected.as_ref().and_then(|k| keys.iter().position(|x| x == k)) {
            self.list.select_row(self.list.row_at_index(i as i32).as_ref());
        }
        *self.row_keys.borrow_mut() = keys;
        *self.selected.borrow_mut() = selected;
        self.hint.set_visible(profiles.is_empty() && !self.compact.get());
        self.rebuilding.set(false);
        self.show_page();
    }

    fn build_row(self: &Rc<Self>, p: &Profile) -> gtk::ListBoxRow {
        let key = session_key(p);
        let status = self.status_of(&key);
        let row = gtk::ListBoxRow::new();
        let mut tip = format!("{} — {}", p.name, p.host);

        if self.compact.get() {
            let overlay = gtk::Overlay::builder().child(&avatar::avatar(p, 34)).halign(gtk::Align::Center).build();
            if let Some(status) = status {
                let dot = avatar::dot(status, 11, true);
                dot.set_halign(gtk::Align::End);
                dot.set_valign(gtk::Align::End);
                overlay.add_overlay(&dot);
            }
            overlay.set_margin_top(2);
            overlay.set_margin_bottom(2);
            row.set_child(Some(&overlay));
        } else {
            let line = gtk::Box::builder().spacing(10).margin_top(3).margin_bottom(3).build();
            line.append(&avatar::avatar(p, 30));
            let text = gtk::Box::builder().orientation(gtk::Orientation::Vertical).hexpand(true).valign(gtk::Align::Center).build();
            text.append(&gtk::Label::builder().label(&p.name).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).build());
            let detail = match self.endings.borrow().get(&key) {
                Some(Ending::Error { title, .. }) if status != Some(Status::Open) => title.clone(),
                _ => host_line(p),
            };
            text.append(
                &gtk::Label::builder()
                    .label(&detail)
                    .xalign(0.0)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .css_classes(["caption", "dim-label"])
                    .build(),
            );
            line.append(&text);
            if let Some(status) = status {
                let dot = avatar::dot(status, 8, false);
                dot.set_margin_end(4);
                line.append(&dot);
            }
            row.set_child(Some(&line));
        }
        match (status, self.endings.borrow().get(&key)) {
            (Some(Status::Open), _) => tip.push_str("\nOpen"),
            (_, Some(Ending::Error { title, .. })) => tip.push_str(&format!("\n{title}")),
            _ => {}
        }
        row.set_tooltip_text(Some(&tip));
        self.add_row_menu(&row, p, status == Some(Status::Open));
        row
    }

    /// The right-click menu of a connection.
    fn add_row_menu(self: &Rc<Self>, row: &gtk::ListBoxRow, p: &Profile, running: bool) {
        let menu = gio::Menu::new();
        let first = gio::Menu::new();
        if running {
            first.append(Some("_Disconnect"), Some("row.disconnect"));
        } else {
            first.append(Some("_Connect"), Some("row.connect"));
        }
        menu.append_section(None, &first);
        let middle = gio::Menu::new();
        middle.append(Some("_Edit…"), Some("row.edit"));
        middle.append(Some("D_uplicate"), Some("row.duplicate"));
        middle.append(Some("E_xport…"), Some("row.export"));
        middle.append(Some("Show _Log"), Some("row.log"));
        menu.append_section(None, &middle);
        let last = gio::Menu::new();
        last.append(Some("_Delete…"), Some("row.delete"));
        menu.append_section(None, &last);

        let actions = gio::SimpleActionGroup::new();
        let add = |name: &str, f: fn(&Rc<Self>, Profile)| {
            let action = gio::SimpleAction::new(name, None);
            let (weak, p) = (Rc::downgrade(self), p.clone());
            action.connect_activate(move |_, _| {
                if let Some(this) = weak.upgrade() {
                    f(&this, p.clone());
                }
            });
            actions.add_action(&action);
        };
        add("connect", |this, p| this.connect(p));
        add("disconnect", |this, p| this.disconnect(&p));
        add("edit", |this, p| this.edit(p, false));
        add("duplicate", |this, p| this.duplicate(p));
        add("export", |this, p| this.export(p));
        add("log", |this, p| this.show_log(&p));
        add("delete", |this, p| this.confirm_delete(p));
        row.insert_action_group("row", Some(&actions));

        let click = gtk::GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
        let weak_row = row.downgrade();
        click.connect_pressed(move |gesture, _, x, y| {
            let Some(row) = weak_row.upgrade() else { return };
            gesture.set_state(gtk::EventSequenceState::Claimed);
            let popover = gtk::PopoverMenu::from_model(Some(&menu));
            popover.set_parent(&row);
            popover.set_has_arrow(false);
            popover.set_halign(gtk::Align::Start);
            popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
            popover.connect_closed(|popover| {
                // After the menu item's action has run.
                let popover = popover.clone();
                glib::idle_add_local_once(move || popover.unparent());
            });
            popover.popup();
        });
        row.add_controller(click);
    }

    fn toggle_compact(self: &Rc<Self>) {
        self.compact.set(!self.compact.get());
        let flag = compact_flag();
        let saved = if self.compact.get() {
            flag.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&flag, b""))
        } else {
            std::fs::remove_file(&flag).or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) })
        };
        if let Err(e) = saved {
            eprintln!("couldn't remember the sidebar mode in {}: {e}", flag.display());
        }
        self.apply_sidebar_mode();
        self.rebuild_rows();
    }

    /// Sizes the sidebar for its mode and shows what belongs in it.
    fn apply_sidebar_mode(&self) {
        let compact = self.compact.get();
        if compact {
            self.split.set_min_sidebar_width(RAIL_WIDTH);
            self.split.set_max_sidebar_width(RAIL_WIDTH);
        } else {
            self.split.set_max_sidebar_width(320.0);
            self.split.set_min_sidebar_width(220.0);
        }
        self.quick.set_visible(!compact);
        self.heading.set_visible(!compact);
        self.rail_add.set_visible(compact);
        let (icon, tip) = if compact { ("pan-end-symbolic", "Show Full Sidebar") } else { ("pan-start-symbolic", "Show Only Avatars") };
        self.compact_button.set_icon_name(icon);
        self.compact_button.set_tooltip_text(Some(tip));
        self.compact_button.set_halign(if compact { gtk::Align::Center } else { gtk::Align::Start });
        if let Some(footer) = self.compact_button.parent() {
            footer.set_halign(if compact { gtk::Align::Center } else { gtk::Align::Fill });
        }
    }

    // -- The page -------------------------------------------------------------

    /// Shows the selected connection's page: what it's doing and what can
    /// be done next, centred, as on the Mac.
    fn show_page(self: &Rc<Self>) {
        let key = self.selected.borrow().clone();
        let p = key.as_deref().and_then(|k| self.profile_by_key(k));
        let Some(p) = p else {
            self.title.set_title("PlainRDP");
            self.title.set_subtitle("");
            self.window.set_title(Some("PlainRDP"));
            self.page.set_child(Some(&self.empty_page()));
            return;
        };
        let key = session_key(&p);
        self.title.set_title(&p.name);
        self.title.set_subtitle(&p.host);
        self.window.set_title(Some(&format!("{} — PlainRDP", p.name)));

        let running = self.sessions.borrow().contains_key(&key);
        let ending = self.endings.borrow().get(&key).cloned();
        type Action = Box<dyn Fn(&Rc<Window>, &Profile)>;
        let (title, message, buttons): (String, String, Vec<(&str, Action)>) = match (running, ending) {
            (true, _) => (
                format!("{} Is Open", p.name),
                format!("The session is in its own FreeRDP window.\n{}", host_line(&p)),
                vec![
                    ("Disconnect", Box::new(|this, p| this.disconnect(p))),
                    ("Edit Connection…", Box::new(|this, p| this.edit(p.clone(), false))),
                ],
            ),
            (false, Some(Ending::Error { title, message, auth, .. })) => (
                title,
                message,
                vec![
                    if auth {
                        ("Try Again", Box::new(|this: &Rc<Window>, p: &Profile| {
                            this.ask_and_launch(p.clone(), Some("The username or password was incorrect."))
                        }) as Action)
                    } else {
                        ("Reconnect", Box::new(|this: &Rc<Window>, p: &Profile| this.connect(p.clone())) as Action)
                    },
                    ("Show Log", Box::new(|this, p| this.show_log(p))),
                    ("Edit Connection…", Box::new(|this, p| this.edit(p.clone(), false))),
                    ("Dismiss", Box::new(|this, p| this.dismiss(p))),
                ],
            ),
            (false, Some(Ending::Notice(message))) => (
                format!("{} Disconnected", p.name),
                message,
                vec![
                    ("Reconnect", Box::new(|this, p| this.connect(p.clone()))),
                    ("Dismiss", Box::new(|this, p| this.dismiss(p))),
                ],
            ),
            (false, _) => (
                p.name.clone(),
                host_line(&p),
                vec![
                    ("Connect", Box::new(|this, p| this.connect(p.clone()))),
                    ("Edit Connection…", Box::new(|this, p| this.edit(p.clone(), false))),
                ],
            ),
        };

        let stack = centred_box();
        stack.append(&avatar::avatar(&p, 72));
        stack.append(
            &gtk::Label::builder()
                .label(&title)
                .wrap(true)
                .justify(gtk::Justification::Center)
                .css_classes(["session-title"])
                .margin_top(4)
                .build(),
        );
        if !message.is_empty() {
            stack.append(
                &gtk::Label::builder()
                    .label(&message)
                    .wrap(true)
                    .max_width_chars(52)
                    .justify(gtk::Justification::Center)
                    .css_classes(["dim-label"])
                    .build(),
            );
        }
        let row = gtk::Box::builder().spacing(8).halign(gtk::Align::Center).margin_top(8).build();
        for (i, (label, f)) in buttons.into_iter().enumerate() {
            let b = gtk::Button::with_label(label);
            if i == 0 && !running {
                b.add_css_class("suggested-action");
            }
            let (weak, p) = (Rc::downgrade(self), p.clone());
            b.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    f(&this, &p);
                }
            });
            row.append(&b);
        }
        stack.append(&row);
        self.page.set_child(Some(&stack));
    }

    /// The page when no connection is chosen.
    fn empty_page(&self) -> gtk::Widget {
        let stack = centred_box();
        stack.append(&gtk::Image::builder().icon_name(crate::APP_ID).pixel_size(96).build());
        let none = self.profiles.borrow().is_empty();
        let text = if none {
            "No saved connections yet."
        } else {
            "Click a connection in the sidebar to connect. Right-click it for more."
        };
        stack.append(&gtk::Label::builder().label(text).wrap(true).justify(gtk::Justification::Center).css_classes(["dim-label"]).build());
        if none {
            stack.append(
                &gtk::Button::builder()
                    .label("New Connection")
                    .halign(gtk::Align::Center)
                    .css_classes(["pill", "suggested-action"])
                    .action_name("win.new")
                    .margin_top(8)
                    .build(),
            );
        }
        stack.upcast()
    }

    fn select_key(self: &Rc<Self>, key: &str) {
        *self.selected.borrow_mut() = Some(key.to_string());
        self.rebuild_rows();
    }

    fn toast(&self, text: &str) {
        self.toasts.add_toast(adw::Toast::new(text));
    }

    fn dismiss(self: &Rc<Self>, p: &Profile) {
        self.endings.borrow_mut().remove(&session_key(p));
        self.rebuild_rows();
    }

    fn show_log(&self, p: &Profile) {
        let path = freerdp::log_path(&p.name);
        if !path.exists() {
            self.toast(&format!("{} has no session log yet", p.name));
            return;
        }
        let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(&path)));
        let toasts = self.toasts.clone();
        launcher.launch(Some(&self.window), gio::Cancellable::NONE, move |result| {
            if let Err(e) = result {
                toasts.add_toast(adw::Toast::new(&format!("Couldn't open the log: {e}")));
            }
        });
    }

    // -- Connecting -----------------------------------------------------------

    fn quick_connect(self: &Rc<Self>) {
        let host = self.quick.text().trim().to_string();
        if host.is_empty() {
            self.quick.grab_focus();
            return;
        }
        // Connecting to a name that's already saved uses its settings.
        let saved = self
            .profiles
            .borrow()
            .iter()
            .find(|p| p.host.eq_ignore_ascii_case(&host) || p.name.eq_ignore_ascii_case(&host))
            .cloned();
        self.quick.set_text("");
        self.connect(saved.unwrap_or_else(|| Profile::new_for_host(&host)));
    }

    fn connect(self: &Rc<Self>, p: Profile) {
        let key = session_key(&p);
        if p.path.is_some() {
            self.endings.borrow_mut().remove(&key);
            self.select_key(&key);
        }
        if self.sessions.borrow().contains_key(&key) {
            if p.path.is_none() {
                self.toast(&format!("Already connected to {}", p.name));
            }
            return;
        }
        match credentials::lookup(&p) {
            Some(password) => self.launch(p, Some(password)),
            None => self.ask_and_launch(p, None),
        }
    }

    fn ask_and_launch(self: &Rc<Self>, p: Profile, message: Option<&str>) {
        let weak = Rc::downgrade(self);
        let original = p.clone();
        prompt::ask(&self.window, p, message, move |answer| {
            let Some(this) = weak.upgrade() else { return };
            let mut p = answer.profile;
            // Remember a username typed for a saved connection.
            if p.path.is_some() && !same_account(&p, &original) {
                if let Err(e) = profile::save(&mut p) {
                    this.toast(&format!("Couldn't save the connection: {e}"));
                }
                this.reload();
            }
            if answer.remember
                && let Err(e) = credentials::store(&p, &answer.password)
            {
                this.toast(&format!("Couldn't save the password: {e}"));
            }
            this.endings.borrow_mut().remove(&session_key(&p));
            this.launch(p, Some(answer.password));
        });
    }

    /// Picks a window size for "Automatic": 80% of the current monitor.
    fn auto_size(&self) -> (u32, u32) {
        let monitor = self.window.surface().and_then(|s| gdk::Display::default()?.monitor_at_surface(&s));
        match monitor {
            Some(m) => {
                let g = m.geometry();
                let even = |v: i32| ((v as f64 * 0.8) as u32) & !1;
                (even(g.width()).max(800), even(g.height()).max(600))
            }
            None => (1600, 900),
        }
    }

    fn launch(self: &Rc<Self>, p: Profile, password: Option<String>) {
        let cant = |message: String| Ending::Error { title: "Can't Connect".into(), message, auth: false, log: String::new() };
        let (client, kind) = match freerdp::resolve_client(&p) {
            Ok(found) => found,
            Err(message) => return self.report(&p, cant(message)),
        };
        let args = match freerdp::build_args(&p, kind, password.as_deref(), self.auto_size()) {
            Ok(args) => args,
            Err(message) => return self.report(&p, cant(message)),
        };

        let key = session_key(&p);
        let weak = Rc::downgrade(self);
        let ended_profile = p.clone();
        let session = Session::start(&p.name, client, &args, p.host.clone(), move |id, ending| {
            if let Some(this) = weak.upgrade() {
                this.session_ended(id, ended_profile, ending);
            }
        });
        match session {
            Ok(session) => {
                self.sessions.borrow_mut().insert(key, session);
                self.rebuild_rows();
                if p.path.is_none() {
                    self.offer_to_save(p);
                } else if p.screen != profile::ScreenMode::Window {
                    self.toast(&format!("Connecting to {}… Press {} to leave full screen", p.name, kind.leave_fullscreen_keys()));
                } else {
                    self.toast(&format!("Connecting to {}…", p.name));
                }
            }
            Err(message) => self.report(&p, cant(message)),
        }
    }

    fn offer_to_save(self: &Rc<Self>, p: Profile) {
        let toast = adw::Toast::builder().title(format!("Connecting to {}…", p.host)).button_label("Save").timeout(6).build();
        let weak = Rc::downgrade(self);
        toast.connect_button_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.edit(p.clone(), true);
            }
        });
        self.toasts.add_toast(toast);
    }

    fn disconnect(self: &Rc<Self>, p: &Profile) {
        if let Some(session) = self.sessions.borrow().get(&session_key(p)) {
            session.disconnect();
        }
    }

    fn session_ended(self: &Rc<Self>, id: u64, p: Profile, ending: Ending) {
        // The session may have moved to a new key if its connection was
        // renamed, so find it by id. Use the connection as it is now.
        let key = self.sessions.borrow().iter().find(|(_, s)| s.id() == id).map(|(k, _)| k.clone());
        let p = match key {
            Some(key) => {
                self.sessions.borrow_mut().remove(&key);
                self.profile_by_key(&key).unwrap_or(p)
            }
            None => p,
        };

        // The window was closed while sessions ran. Bring it back to show
        // an error; otherwise quit once the last session has ended.
        if !self.window.is_visible() {
            if matches!(ending, Ending::Error { .. }) {
                self.window.present();
            } else if self.sessions.borrow().is_empty() {
                self.window.close();
                return;
            }
        }
        self.report(&p, ending);
    }

    /// Shows how a session ended: on a saved connection's page and in the
    /// sidebar, or for a Quick Connect in a toast or dialog.
    fn report(self: &Rc<Self>, p: &Profile, ending: Ending) {
        let key = session_key(p);
        if p.path.is_none() {
            self.rebuild_rows();
            match ending {
                Ending::Normal => {}
                Ending::Notice(text) => self.toast(&format!("{}: {text}", p.name)),
                Ending::Error { title, message, auth, log } => self.show_error(&title, &message, &log, p, auth),
            }
            return;
        }
        let is_error = matches!(ending, Ending::Error { .. });
        let title = match &ending {
            Ending::Error { title, .. } => title.clone(),
            _ => String::new(),
        };
        match ending {
            Ending::Normal => {
                self.endings.borrow_mut().remove(&key);
            }
            ending => {
                self.endings.borrow_mut().insert(key.clone(), ending);
            }
        }
        // An error is shown straight away unless another connection's page
        // is up; then the sidebar marks it and a toast offers to show it.
        let elsewhere = self.selected.borrow().as_ref().is_some_and(|k| *k != key);
        if is_error && !elsewhere {
            self.select_key(&key);
        } else {
            self.rebuild_rows();
        }
        if is_error && elsewhere {
            let toast = adw::Toast::builder().title(format!("{}: {title}", p.name)).button_label("Show").build();
            let weak = Rc::downgrade(self);
            toast.connect_button_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.select_key(&key);
                }
            });
            self.toasts.add_toast(toast);
        }
    }

    /// Errors for Quick Connect sessions, which have no page of their own.
    fn show_error(self: &Rc<Self>, title: &str, message: &str, log: &str, p: &Profile, auth: bool) {
        let dialog = adw::AlertDialog::builder().heading(title).body(message).close_response("close").build();
        dialog.add_response("close", "Close");
        if auth {
            dialog.add_response("retry", "Try Again");
            dialog.set_response_appearance("retry", adw::ResponseAppearance::Suggested);
            dialog.set_default_response(Some("retry"));
        }
        if !log.trim().is_empty() {
            let view = gtk::TextView::builder()
                .editable(false)
                .monospace(true)
                .wrap_mode(gtk::WrapMode::WordChar)
                .top_margin(6)
                .bottom_margin(6)
                .left_margin(6)
                .right_margin(6)
                .build();
            view.buffer().set_text(log);
            let scroller = gtk::ScrolledWindow::builder().min_content_height(180).child(&view).css_classes(["card"]).build();
            dialog.set_extra_child(Some(&gtk::Expander::builder().label("Details").child(&scroller).build()));
        }
        let weak = Rc::downgrade(self);
        let p = p.clone();
        dialog.connect_response(Some("retry"), move |_, _| {
            if let Some(this) = weak.upgrade() {
                this.ask_and_launch(p.clone(), Some("The username or password was incorrect."));
            }
        });
        dialog.present(Some(&self.window));
    }

    // -- Managing connections -------------------------------------------------

    fn edit(self: &Rc<Self>, p: Profile, is_new: bool) {
        let title = if is_new { "New Connection" } else { "Edit Connection" };
        let before = p.clone();
        let weak = Rc::downgrade(self);
        editor::open(&self.window, p, title, move |mut p, password| {
            let Some(this) = weak.upgrade() else { return };
            if let Err(e) = profile::save(&mut p) {
                this.toast(&format!("Couldn't save the connection: {e}"));
                return;
            }
            if !same_account(&before, &p) {
                this.forget_password_if_unused(&before, &p);
            }
            if password.is_empty() {
                this.forget_password_if_unused(&p, &p);
            } else if let Err(e) = credentials::store(&p, &password) {
                this.toast(&format!("Couldn't save the password: {e}"));
            }
            // A renamed connection keeps its running session, its ending
            // and its place as the one shown.
            let new_key = session_key(&p);
            if before.path.is_some() {
                let old_key = session_key(&before);
                if old_key != new_key {
                    let moved = this.sessions.borrow_mut().remove(&old_key);
                    if let Some(s) = moved {
                        this.sessions.borrow_mut().insert(new_key.clone(), s);
                    }
                    let ending = this.endings.borrow_mut().remove(&old_key);
                    if let Some(e) = ending {
                        this.endings.borrow_mut().insert(new_key.clone(), e);
                    }
                }
            }
            *this.selected.borrow_mut() = Some(new_key);
            this.reload();
            if before.avatar != p.avatar && !before.avatar.is_empty() {
                profile::remove_avatar_if_unused(&before.avatar, &this.profiles.borrow());
            }
        });
    }

    /// Clears `account`'s stored password unless another saved connection
    /// (other than `except`) still uses it.
    fn forget_password_if_unused(&self, account: &Profile, except: &Profile) {
        let in_use = self
            .profiles
            .borrow()
            .iter()
            .any(|o| o.path != except.path && o.path != account.path && same_account(o, account));
        if !in_use {
            credentials::clear(account);
        }
    }

    fn duplicate(self: &Rc<Self>, p: Profile) {
        let mut copy = p;
        copy.path = None;
        copy.id.clear();
        copy.name = format!("{} (Copy)", copy.name);
        // The copy gets its own picture, so deleting one keeps the other's.
        if let Some(path) = copy.avatar_path() {
            copy.avatar = profile::store_avatar(&path).unwrap_or_default();
        }
        match profile::save(&mut copy) {
            Ok(()) => {
                self.reload();
                self.edit(copy, false);
            }
            Err(e) => self.toast(&format!("Couldn't duplicate the connection: {e}")),
        }
    }

    fn confirm_delete(self: &Rc<Self>, p: Profile) {
        let dialog = adw::AlertDialog::builder()
            .heading(format!("Delete “{}”?", p.name))
            .body("The saved connection and its stored password will be removed.")
            .default_response("cancel")
            .close_response("cancel")
            .build();
        dialog.add_responses(&[("cancel", "Cancel"), ("delete", "Delete")]);
        dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
        let weak = Rc::downgrade(self);
        dialog.connect_response(Some("delete"), move |_, _| {
            let Some(this) = weak.upgrade() else { return };
            match profile::delete(&p) {
                Ok(()) => {
                    this.forget_password_if_unused(&p, &p);
                    this.endings.borrow_mut().remove(&session_key(&p));
                    this.reload();
                    if !p.avatar.is_empty() {
                        profile::remove_avatar_if_unused(&p.avatar, &this.profiles.borrow());
                    }
                    this.toast(&format!("Deleted {}", p.name));
                }
                Err(e) => this.toast(&format!("Couldn't delete the connection: {e}")),
            }
        });
        dialog.present(Some(&self.window));
    }

    fn rdp_filter() -> gio::ListStore {
        let filter = gtk::FileFilter::new();
        filter.set_name(Some("Remote Desktop Files"));
        filter.add_pattern("*.rdp");
        filter.add_pattern("*.RDP");
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter);
        filters
    }

    fn import(self: &Rc<Self>) {
        let dialog = gtk::FileDialog::builder().title("Import Connection").filters(&Self::rdp_filter()).build();
        let weak = Rc::downgrade(self);
        dialog.open_multiple(Some(&self.window), gio::Cancellable::NONE, move |result| {
            let (Some(this), Ok(files)) = (weak.upgrade(), result) else { return };
            let mut imported = 0;
            let mut reset: Vec<&str> = Vec::new();
            for file in files.iter::<gio::File>().flatten() {
                let Some(path) = file.path() else { continue };
                let result = profile::import_file(&path).and_then(|(mut p, r)| {
                    // A picture name from elsewhere could name another
                    // connection's picture, and an id another connection's.
                    p.avatar.clear();
                    if this.profiles.borrow().iter().any(|o| o.id == p.id) {
                        p.id.clear();
                    }
                    profile::save(&mut p)?;
                    this.profiles.borrow_mut().push(p);
                    Ok(r)
                });
                match result {
                    Ok(r) => {
                        imported += 1;
                        for x in r {
                            if !reset.contains(&x) {
                                reset.push(x);
                            }
                        }
                    }
                    Err(e) => this.toast(&format!("Couldn't import {}: {e}", path.display())),
                }
            }
            this.reload();
            match imported {
                0 => {}
                1 => this.toast("Imported 1 connection"),
                n => this.toast(&format!("Imported {n} connections")),
            }
            if !reset.is_empty() {
                this.toast(&format!(
                    "For safety, imported files can't set {}. Turn them on in Edit if you trust the file.",
                    reset.join(", ")
                ));
            }
        });
    }

    fn export(self: &Rc<Self>, p: Profile) {
        let dialog = gtk::FileDialog::builder()
            .title("Export Connection")
            .initial_name(format!("{}.rdp", p.name))
            .filters(&Self::rdp_filter())
            .build();
        let weak = Rc::downgrade(self);
        dialog.save(Some(&self.window), gio::Cancellable::NONE, move |result| {
            let (Some(this), Ok(file)) = (weak.upgrade(), result) else { return };
            let Some(path) = file.path() else { return };
            // Exported files carry no PlainRDP id or picture.
            let mut copy = p.clone();
            copy.id.clear();
            copy.avatar.clear();
            match profile::write_file(&copy, &path) {
                Ok(()) => this.toast(&format!("Exported {}", p.name)),
                Err(e) => this.toast(&format!("Couldn't export: {e}")),
            }
        });
    }

    fn about(&self) {
        let client = freerdp::resolve_client(&Profile::default())
            .map(|(c, _)| c.display().to_string())
            .unwrap_or_else(|_| "not found".into());
        adw::AboutDialog::builder()
            .application_name("PlainRDP")
            .application_icon(crate::APP_ID)
            .version(env!("CARGO_PKG_VERSION"))
            .comments(format!("A simple front end for FreeRDP.\n\nFreeRDP client: {client}"))
            .build()
            .present(Some(&self.window));
    }
}

fn centred_box() -> gtk::Box {
    gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .vexpand(true)
        .margin_top(24)
        .margin_bottom(24)
        .margin_start(24)
        .margin_end(24)
        .build()
}

#[cfg(debug_assertions)]
fn snapshot_loop(window: adw::ApplicationWindow, dir: PathBuf, n: u32) {
    glib::timeout_add_local_once(std::time::Duration::from_secs(2), move || {
        let (w, h) = (window.width() as f64, window.height() as f64);
        let paintable = gtk::WidgetPaintable::new(Some(&window));
        let snapshot = gtk::Snapshot::new();
        paintable.snapshot(&snapshot, w, h);
        if let Some(node) = snapshot.to_node()
            && let Some(renderer) = window.renderer()
        {
            let path = dir.join(format!("{n}.png"));
            if let Err(e) = renderer.render_texture(&node, None).save_to_png(&path) {
                eprintln!("plainrdp: couldn't write {}: {e}", path.display());
            }
        }
        snapshot_loop(window, dir, n + 1);
    });
}
