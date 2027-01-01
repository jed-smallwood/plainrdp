//! Tabs: one for every open session. A session
//! PlainRDP draws itself (an embedded one) shows its desktop in its tab; one
//! in FreeRDP's own window shows its state. A tab can move to a window of
//! its own, by dragging it out or from its menu, to put a session on another
//! monitor, full screen if wanted (Ctrl+Alt+Enter).

use std::rc::Rc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use super::{Window, session_key};
use crate::credentials;
use crate::freerdp::{self, Ending, Kind};
use crate::profile::{Profile, ScreenMode};
use crate::rdp::ipc::ToHelper;
use crate::rdp::session::{Embedded, Event, Shortcut, Sizing};

/// Longest the "Connecting…" screen waits for more than one flat colour.
const PICTURE_WAIT: Duration = Duration::from_secs(15);

pub(super) struct Tab {
    /// Stays the same when the connection is renamed, unlike its key.
    pub id: u64,
    pub profile: Profile,
    pub page: adw::TabPage,
    /// "status" (what's happening) or "view" (the desktop).
    pub stack: gtk::Stack,
    pub status: adw::Bin,
    /// Connected, but waiting for more than one flat colour before showing
    /// the desktop: some servers paint the screen white while they start.
    pub awaiting_picture: Option<Instant>,
    /// Laying out the tab before connecting, to know what size to ask for.
    pub starting: bool,
    /// The session wouldn't type the desktop login's username, so the
    /// password that would follow isn't typed either.
    pub type_refused: bool,
    /// Shares SSH keys with the session until it ends.
    pub keys: Option<super::keys::Sharing>,
    /// For a tab on all monitors.
    pub everywhere: super::spread::Everywhere,
}

/// A tab strip, made to sit in a header bar in place of the title, and
/// its tabs, with the group for the tab menu's actions.
pub(super) fn tab_area() -> (adw::TabBar, adw::TabView, gio::SimpleActionGroup) {
    let view = adw::TabView::builder().vexpand(true).build();
    let menu = gio::Menu::new();
    let first = gio::Menu::new();
    first.append(Some("_Reconnect"), Some("tab.reconnect"));
    first.append(Some("_Disconnect"), Some("tab.disconnect"));
    menu.append_section(None, &first);
    let login = gio::Menu::new();
    login.append(Some("_Type Desktop Login"), Some("tab.typelogin"));
    menu.append_section(None, &login);
    let second = gio::Menu::new();
    second.append(Some("Use _All Monitors"), Some("tab.everywhere"));
    second.append(Some("Move to _New Window"), Some("tab.detach"));
    // Only in a window of its own.
    let attach = gio::MenuItem::new(Some("Move to _Main Window"), Some("tab.attach"));
    attach.set_attribute_value("hidden-when", Some(&"action-disabled".to_variant()));
    second.append_item(&attach);
    second.append(Some("Show _Log"), Some("tab.log"));
    menu.append_section(None, &second);
    let third = gio::Menu::new();
    third.append(Some("_Close Tab"), Some("tab.close"));
    menu.append_section(None, &third);
    view.set_menu_model(Some(&menu));
    let bar = adw::TabBar::builder().view(&view).autohide(false).hexpand(true).css_classes(["inline"]).build();
    // The menu opens from the strip, which isn't inside the view. It only
    // finds actions the strip had before it was put in a window.
    let actions = gio::SimpleActionGroup::new();
    bar.insert_action_group("tab", Some(&actions));
    (bar, view, actions)
}

impl Window {
    /// Connects a tab strip's signals: closing, selecting, the tab menu,
    /// and dragging a tab out into a new window.
    pub(super) fn setup_view(self: &Rc<Self>, view: &adw::TabView, actions: &gio::SimpleActionGroup) {
        self.views.borrow_mut().push(view.clone());

        let weak = Rc::downgrade(self);
        view.connect_close_page(move |view, page| {
            let Some(this) = weak.upgrade() else { return glib::Propagation::Proceed };
            // The Overview stays.
            if page == &this.overview_page {
                view.close_page_finish(page, false);
                return glib::Propagation::Stop;
            }
            this.on_close_page(page);
            view.close_page_finish(page, true);
            glib::Propagation::Stop
        });
        // The Overview stays in the main window, even if dragged out.
        let weak = Rc::downgrade(self);
        view.connect_page_attached(move |view, page, _| {
            let Some(this) = weak.upgrade() else { return };
            if page == &this.overview_page && view != &this.tab_view {
                let (from, page) = (view.clone(), page.clone());
                glib::idle_add_local_once(move || from.transfer_page(&page, &this.tab_view, 0));
            }
        });
        let weak = Rc::downgrade(self);
        view.connect_selected_page_notify(move |view| {
            let Some(this) = weak.upgrade() else { return };
            if view.selected_page().as_ref() == Some(&this.overview_page) {
                if this.selected.borrow().is_some() {
                    this.show_overview();
                }
                return;
            }
            let Some(key) = view.selected_page().and_then(|p| this.key_of_page(&p)) else { return };
            // Only the main window's choice is the sidebar's.
            if view == &this.tab_view {
                this.select_key(&key);
            }
            this.show_desktop_focus(&key);
            this.offer_clipboard();
        });
        let weak = Rc::downgrade(self);
        view.connect_n_pages_notify(move |view| {
            let Some(this) = weak.upgrade() else { return };
            this.queue_tab_lines();
            if view == &this.tab_view {
                this.update_content();
            } else if view.n_pages() == 0 {
                // A window of its own with no tabs left closes.
                if let Some(window) = view.root().and_downcast::<gtk::Window>() {
                    window.close();
                }
            }
        });
        let weak = Rc::downgrade(self);
        let group = actions.clone();
        view.connect_setup_menu(move |view, page| {
            let Some(this) = weak.upgrade() else { return };
            *this.menu_page.borrow_mut() = page.cloned();
            // The Overview's tab has nothing to act on.
            let key = page.and_then(|p| this.key_of_page(p));
            for name in group.list_actions() {
                let enabled = match name.as_str() {
                    "typelogin" => key.as_deref().is_some_and(|k| this.can_type_login(k)),
                    "everywhere" => key.as_deref().is_some_and(|k| {
                        this.embedded.borrow().contains_key(k) && this.tab_profile(k).is_some_and(|p| this.can_be_everywhere(&p))
                    }),
                    "attach" => key.is_some() && view != &this.tab_view,
                    _ => key.is_some(),
                };
                if let Some(action) = group.lookup_action(&name).and_downcast::<gio::SimpleAction>() {
                    action.set_enabled(enabled);
                }
            }
        });
        let weak = Rc::downgrade(self);
        view.connect_create_window(move |_| weak.upgrade().map(|this| this.new_tab_window(false, None)));

        let add = |name: &str, f: fn(&Rc<Self>, &str)| {
            let action = gio::SimpleAction::new(name, None);
            let weak = Rc::downgrade(self);
            action.connect_activate(move |_, _| {
                let Some(this) = weak.upgrade() else { return };
                let page = this.menu_page.borrow().clone();
                if let Some(key) = page.and_then(|p| this.key_of_page(&p)) {
                    f(&this, &key);
                }
            });
            actions.add_action(&action);
        };
        add("reconnect", |this, key| {
            let p = this.tab_profile(key);
            if let Some(p) = p {
                this.disconnect_key(key);
                this.connect(p);
            }
        });
        add("disconnect", |this, key| this.disconnect_key(key));
        add("everywhere", |this, key| {
            let home = this.place_in_main(key);
            this.go_everywhere(key, home);
        });
        add("detach", |this, key| this.detach(key, false, None));
        add("attach", |this, key| this.attach(key, i32::MAX));
        add("log", |this, key| {
            if let Some(p) = this.tab_profile(key) {
                this.show_log(&p);
            }
        });
        add("close", |this, key| this.close_tab(key));
        add("typelogin", |this, key| this.type_desktop_login(key));
    }

    /// Colours the line along each session tab's bottom, in every window,
    /// once the strips have made their tabs.
    pub(super) fn queue_tab_lines(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            let Some(this) = weak.upgrade() else { return };
            let roots: Vec<gtk::Widget> = this.views.borrow().iter().filter_map(|v| v.root()).map(|r| r.upcast()).collect();
            for root in roots {
                this.colour_tab_lines(&root);
            }
        });
    }

    fn colour_tab_lines(&self, widget: &gtk::Widget) {
        // libadwaita's tab widget, which names its page.
        if widget.css_name() == "tab" && widget.find_property("page").is_some() {
            let page = widget.property::<Option<adw::TabPage>>("page");
            let colour = page.and_then(|p| self.key_of_page(&p)).and_then(|k| self.tab_profile(&k)).map(|p| p.palette_entry().0);
            for class in widget.css_classes() {
                if class.starts_with("line-") || class == "connection-line" {
                    widget.remove_css_class(&class);
                }
            }
            if let Some(colour) = colour {
                widget.add_css_class("connection-line");
                widget.add_css_class(&format!("line-{colour}"));
            }
            return;
        }
        let mut child = widget.first_child();
        while let Some(c) = child {
            self.colour_tab_lines(&c);
            child = c.next_sibling();
        }
    }

    /// Clicking the tab that's already chosen, while a connection's page
    /// shows instead, goes to that tab: the strip alone doesn't say so.
    pub(super) fn setup_tab_bar(self: &Rc<Self>) {
        let click = gtk::GestureClick::builder().button(gdk::BUTTON_PRIMARY).propagation_phase(gtk::PropagationPhase::Capture).build();
        let weak = Rc::downgrade(self);
        click.connect_pressed(move |gesture, _, x, y| {
            let (Some(this), Some(bar)) = (weak.upgrade(), gesture.widget()) else { return };
            if !on_tab(&bar, x, y) {
                return;
            }
            // After the strip has chosen the tab.
            glib::idle_add_local_once(move || this.tab_clicked());
        });
        self.tab_bar.add_controller(click);
    }

    fn tab_clicked(self: &Rc<Self>) {
        if self.content.visible_child_name().as_deref() != Some("home") {
            return;
        }
        let Some(page) = self.tab_view.selected_page() else { return };
        if page == self.overview_page {
            self.show_overview();
        } else if let Some(key) = self.key_of_page(&page) {
            self.select_key(&key);
        }
    }

    /// A window of its own holding a tab strip, for tabs moved out of the
    /// main window. Closing it moves its tabs back. So does leaving full
    /// screen if it's only for that: `home` is the place in the main window
    /// its tab came from.
    fn new_tab_window(self: &Rc<Self>, full_screen: bool, home: Option<i32>) -> adw::TabView {
        let (bar, view, actions) = tab_area();
        let header = adw::HeaderBar::builder().title_widget(&bar).build();
        let back = gtk::Button::builder()
            .label("Move to Main Window")
            .tooltip_text("Move this tab back to the main window")
            .build();
        let (weak, tabs) = (Rc::downgrade(self), view.clone());
        back.connect_clicked(move |_| {
            let Some(this) = weak.upgrade() else { return };
            if let Some(key) = tabs.selected_page().and_then(|p| this.key_of_page(&p)) {
                this.attach(&key, i32::MAX);
                this.window.present();
            }
        });
        header.pack_start(&back);
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&header);
        toolbar.set_content(Some(&view));
        // Full screen leaves only the desktop.
        toolbar.set_reveal_top_bars(!full_screen);
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&toolbar));
        let window = adw::Window::builder()
            .application(&self.window.application().expect("the window has an application"))
            .title("PlainRDP")
            .default_width(self.window.width().max(800))
            .default_height(self.window.height().max(600))
            .content(&toasts)
            .build();
        let (weak, tabs) = (Rc::downgrade(self), view.clone());
        window.connect_fullscreened_notify(move |w| {
            toolbar.set_reveal_top_bars(!w.is_fullscreen());
            if !w.is_fullscreen() {
                toasts.dismiss_all();
                if let Some(this) = weak.upgrade()
                    && let Some(key) = tabs.selected_page().and_then(|p| this.key_of_page(&p))
                {
                    this.stop_everywhere(&key);
                }
                if let Some(at) = home {
                    // Once the window is done changing.
                    let (weak, tabs) = (weak.clone(), tabs.clone());
                    glib::idle_add_local_once(move || {
                        let Some(this) = weak.upgrade() else { return };
                        if let Some(key) = tabs.selected_page().and_then(|p| this.key_of_page(&p)) {
                            this.attach(&key, at);
                        }
                    });
                }
            } else if let Some(this) = weak.upgrade()
                && let Some(page) = tabs.selected_page()
            {
                this.hint_full_screen(&page);
            }
        });
        view.connect_selected_page_notify(move |view| {
            let page = view.selected_page();
            let name = page.as_ref().map(|p| p.title().to_string()).unwrap_or_default();
            window_title(view, &name);
        });
        self.setup_view(&view, &actions);
        let (weak, closing) = (Rc::downgrade(self), view.clone());
        window.connect_close_request(move |_| {
            // Tabs go back to the main window rather than ending.
            if let Some(this) = weak.upgrade() {
                while let Some(page) = (closing.n_pages() > 0).then(|| closing.nth_page(0)) {
                    if let Some(key) = this.key_of_page(&page) {
                        this.stop_everywhere(&key);
                    }
                    let at = this.tab_view.n_pages();
                    closing.transfer_page(&page, &this.tab_view, at);
                }
                this.views.borrow_mut().retain(|v| v != &closing);
                this.window.present();
            }
            glib::Propagation::Proceed
        });
        if full_screen {
            window.fullscreen();
        }
        window.present();
        view
    }

    /// Says how to leave full screen, where nothing else on screen does.
    /// Only over a desktop: the keys work once it has the keyboard.
    fn hint_full_screen(&self, page: &adw::TabPage) {
        let stack = page.child().downcast::<gtk::Stack>().ok();
        if stack.and_then(|s| s.visible_child_name()).as_deref() != Some("view") {
            return;
        }
        let Some(view) = self.view_of(page).filter(|v| v != &self.tab_view) else { return };
        if view.selected_page().as_ref() != Some(page)
            || !view.root().and_downcast::<gtk::Window>().is_some_and(|w| w.is_fullscreen())
        {
            return;
        }
        if let Some(toasts) = view.ancestor(adw::ToastOverlay::static_type()).and_downcast::<adw::ToastOverlay>() {
            toasts.dismiss_all();
            toasts.add_toast(adw::Toast::new(&format!("Press {} to leave full screen", Kind::Embedded.leave_fullscreen_keys())));
        }
    }

    /// Moves a tab into a window of its own.
    pub(super) fn detach(self: &Rc<Self>, key: &str, full_screen: bool, home: Option<i32>) {
        let Some(page) = self.tabs.borrow().get(key).map(|t| t.page.clone()) else { return };
        let Some(from) = self.view_of(&page) else { return };
        let to = self.new_tab_window(full_screen, home);
        from.transfer_page(&page, &to, 0);
    }

    /// Moves a tab back into the main window, at a place in its strip or
    /// the end, and shows it. A window left with no tabs closes itself.
    fn attach(self: &Rc<Self>, key: &str, at: i32) {
        let Some(page) = self.tabs.borrow().get(key).map(|t| t.page.clone()) else { return };
        let Some(from) = self.view_of(&page).filter(|v| v != &self.tab_view) else { return };
        from.transfer_page(&page, &self.tab_view, at.min(self.tab_view.n_pages()));
        self.select_key(key);
        self.select_tab(key);
        self.show_desktop_focus(key);
    }

    // -- Finding tabs ----------------------------------------------------------

    pub(super) fn key_of_page(&self, page: &adw::TabPage) -> Option<String> {
        self.tabs.borrow().iter().find(|(_, t)| &t.page == page).map(|(k, _)| k.clone())
    }

    pub(super) fn key_of_id(&self, id: u64) -> Option<String> {
        self.tabs.borrow().iter().find(|(_, t)| t.id == id).map(|(k, _)| k.clone())
    }

    pub(super) fn tab_profile(&self, key: &str) -> Option<Profile> {
        self.tabs.borrow().get(key).map(|t| t.profile.clone())
    }

    /// The tab strip a page is in: the main window's or a window of its own.
    pub(super) fn view_of(&self, page: &adw::TabPage) -> Option<adw::TabView> {
        self.views.borrow().iter().find(|v| (0..v.n_pages()).any(|i| &v.nth_page(i) == page)).cloned()
    }

    /// Where a tab is in the main window's strip.
    fn place_in_main(&self, key: &str) -> Option<i32> {
        let page = self.tabs.borrow().get(key).map(|t| t.page.clone());
        page.filter(|_| self.has_tab_in_main(key)).map(|p| self.tab_view.page_position(&p))
    }

    pub(super) fn has_tab_in_main(&self, key: &str) -> bool {
        let page = self.tabs.borrow().get(key).map(|t| t.page.clone());
        page.is_some_and(|p| (0..self.tab_view.n_pages()).any(|i| self.tab_view.nth_page(i) == p))
    }

    /// Shows a connection's tab, in whichever window it is.
    pub(super) fn select_tab(self: &Rc<Self>, key: &str) {
        let Some(page) = self.tabs.borrow().get(key).map(|t| t.page.clone()) else { return };
        let Some(view) = self.view_of(&page) else { return };
        view.set_selected_page(&page);
        if let Some(window) = view.root().and_downcast::<gtk::Window>() {
            window.present();
        }
    }

    // -- Making and updating tabs ----------------------------------------------

    /// The tab of a connection, made if it has none.
    pub(super) fn ensure_tab(self: &Rc<Self>, p: &Profile) {
        let key = session_key(p);
        let mut tabs = self.tabs.borrow_mut();
        if let Some(tab) = tabs.get_mut(&key) {
            tab.profile = p.clone();
            tab.page.set_title(&p.name);
            drop(tabs);
            // Its colour may have changed.
            self.queue_tab_lines();
            return;
        }
        drop(tabs);
        let status = adw::Bin::builder().vexpand(true).hexpand(true).build();
        let scroller = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&status).build();
        let stack = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).build();
        stack.add_named(&scroller, Some("status"));
        let page = self.tab_view.append(&stack);
        page.set_title(&p.name);
        page.set_tooltip(&format!("{} — {}", p.name, p.host));
        let id = self.next_tab_id.get() + 1;
        self.next_tab_id.set(id);
        self.tabs
            .borrow_mut()
            .insert(key, Tab { id, profile: p.clone(), page, stack, status, awaiting_picture: None, starting: false, type_refused: false, keys: None, everywhere: Default::default() });
    }

    /// Redraws a tab: its desktop, or what is happening instead.
    pub(super) fn refresh_tab(self: &Rc<Self>, key: &str) {
        let Some((p, stack, status, page, awaiting)) =
            self.tabs.borrow().get(key).map(|t| (t.profile.clone(), t.stack.clone(), t.status.clone(), t.page.clone(), t.awaiting_picture))
        else {
            return;
        };
        let session = self.embedded.borrow().get(key).cloned();
        let starting = self.tabs.borrow().get(key).is_some_and(|t| t.starting);
        let live = session.as_ref().is_some_and(|s| s.is_connected()) && awaiting.is_none();
        page.set_loading(starting || session.as_ref().is_some_and(|s| !s.is_connected()) || awaiting.is_some());
        if let Some(s) = &session
            && stack.child_by_name("view").is_none()
        {
            stack.add_named(&s.view, Some("view"));
        }
        if live {
            let appeared = stack.visible_child_name().as_deref() != Some("view");
            stack.set_visible_child_name("view");
            if appeared {
                self.hint_full_screen(&page);
            }
            if let Some(s) = &session
                && self.view_of(&page).and_then(|v| v.selected_page()).as_ref() == Some(&page)
            {
                s.view.grab_focus();
            }
        } else {
            status.set_child(Some(&self.status_widget(&p, true)));
            stack.set_visible_child_name("status");
        }
    }

    fn show_desktop_focus(&self, key: &str) {
        let session = self.embedded.borrow().get(key).cloned();
        if let Some(s) = session.filter(|s| s.is_connected()) {
            s.view.grab_focus();
        }
    }

    /// Shows the tabs when the chosen connection has one in the main
    /// window, else its page.
    pub(super) fn update_content(self: &Rc<Self>) {
        let key = self.selected.borrow().clone();
        let in_main = key.as_deref().is_some_and(|k| self.has_tab_in_main(k));
        // With nothing chosen, the Overview.
        let overview = key.is_none();
        let tabs = in_main || overview;
        self.content.set_visible_child_name(if tabs { "tabs" } else { "home" });
        // A connection's page shows: no tab is the one shown.
        if tabs {
            self.tab_bar.remove_css_class("page-shown");
        } else {
            self.tab_bar.add_css_class("page-shown");
        }
        if overview && self.tab_view.selected_page().as_ref() != Some(&self.overview_page) {
            self.tab_view.set_selected_page(&self.overview_page);
        }
        if in_main && let Some(k) = key {
            let page = self.tabs.borrow().get(&k).map(|t| t.page.clone());
            if let Some(page) = page
                && self.tab_view.selected_page().as_ref() != Some(&page)
            {
                self.tab_view.set_selected_page(&page);
            }
        }
    }

    /// Asks to close a tab; its session ends with it.
    pub(super) fn close_tab(self: &Rc<Self>, key: &str) {
        let Some(page) = self.tabs.borrow().get(key).map(|t| t.page.clone()) else { return };
        match self.view_of(&page) {
            Some(view) => view.close_page(&page),
            None => self.on_close_page(&page),
        }
    }

    fn on_close_page(self: &Rc<Self>, page: &adw::TabPage) {
        let Some(key) = self.key_of_page(page) else { return };
        self.stop_everywhere(&key);
        self.disconnect_key(&key);
        self.embedded.borrow_mut().remove(&key);
        self.tabs.borrow_mut().remove(&key);
        self.endings.borrow_mut().remove(&key);
        self.rebuild_rows();
    }

    /// Ends a session, embedded or in FreeRDP's own window.
    pub(super) fn disconnect_key(self: &Rc<Self>, key: &str) {
        self.gather(key);
        let session = self.embedded.borrow_mut().remove(key);
        if let Some(s) = session {
            s.disconnect();
        }
        if let Some(tab) = self.tabs.borrow_mut().get_mut(key) {
            tab.keys = None;
        }
        if let Some(session) = self.sessions.borrow().get(key) {
            session.disconnect();
        }
    }

    // -- Embedded sessions -----------------------------------------------------

    /// Opens a connection's tab, waits for it to be laid out, and then
    /// connects asking for a desktop the size of the tab, so it fills it.
    pub(super) fn launch_embedded(self: &Rc<Self>, p: Profile, password: Option<String>) {
        let key = session_key(&p);
        self.ensure_tab(&p);
        if let Some(tab) = self.tabs.borrow_mut().get_mut(&key) {
            tab.starting = true;
        }
        self.refresh_tab(&key);
        self.rebuild_rows();
        // Full screen means a window of its own, full screen.
        if p.screen == ScreenMode::AllMonitors && self.has_tab_in_main(&key) && self.can_be_everywhere(&p) {
            self.go_everywhere(&key, None);
        } else if p.screen != ScreenMode::Window && self.has_tab_in_main(&key) {
            self.detach(&key, true, None);
        } else {
            self.select_tab(&key);
        }
        let Some(area) = self.tabs.borrow().get(&key).map(|t| t.stack.clone()) else { return };
        let (weak, started) = (Rc::downgrade(self), Instant::now());
        let mut last = (0, 0);
        glib::timeout_add_local(Duration::from_millis(30), move || {
            let Some(this) = weak.upgrade() else { return glib::ControlFlow::Break };
            // Cancelled meanwhile: the tab was closed.
            if !this.tabs.borrow().get(&key).is_some_and(|t| t.starting) {
                return glib::ControlFlow::Break;
            }
            // The size has settled when two looks agree (a window going
            // full screen changes it more than once).
            let now = (area.width(), area.height());
            let settled = now == last && now.0 >= 200 && now.1 >= 200;
            last = now;
            if !settled && started.elapsed() < Duration::from_millis(1500) {
                return glib::ControlFlow::Continue;
            }
            let scale = area.native().and_then(|n| n.surface()).map_or(1.0, |s| s.scale());
            let size = if now.0 >= 200 && now.1 >= 200 {
                (((now.0 as f64 * scale) as u32) & !1, (now.1 as f64 * scale) as u32)
            } else {
                (1280, 800)
            };
            this.start_embedded(&key, &p, password.as_deref(), size);
            glib::ControlFlow::Break
        });
    }

    fn start_embedded(self: &Rc<Self>, key: &str, p: &Profile, password: Option<&str>, size: (u32, u32)) {
        if let Some(tab) = self.tabs.borrow_mut().get_mut(key) {
            tab.starting = false;
        }
        let args = match freerdp::build_args(p, Kind::Embedded, password, size) {
            Ok(args) => args,
            Err(message) => {
                return self.report(p, Ending::Error { title: "Can't Connect".into(), message, auth: false });
            }
        };
        let displays = self.displays_to_start_on(key);
        let id = self.tabs.borrow().get(key).map_or(0, |t| t.id);
        let weak = Rc::downgrade(self);
        let sizing = Sizing { dynamic: p.follows_tab() };
        let started = Embedded::start(args, displays, &freerdp::log_path(&p.name), sizing, move |event| {
            if let Some(this) = weak.upgrade() {
                this.on_session_event(id, event);
            }
        });
        match started {
            Ok(session) => {
                let weak = Rc::downgrade(self);
                session.on_shortcut(move |shortcut| {
                    let Some(this) = weak.upgrade() else { return };
                    let Some(key) = this.key_of_id(id) else { return };
                    match shortcut {
                        Shortcut::FullScreen => this.toggle_full_screen(&key),
                        Shortcut::TypeLogin => this.type_desktop_login(&key),
                        Shortcut::Overview => this.show_overview(),
                    }
                });
                self.embedded.borrow_mut().insert(key.to_string(), session);
                self.refresh_tab(key);
                self.rebuild_rows();
            }
            Err(message) => self.report(p, Ending::Error { title: "Can't Connect".into(), message, auth: false }),
        }
    }

    fn on_session_event(self: &Rc<Self>, id: u64, event: Event) {
        let Some(key) = self.key_of_id(id) else { return };
        let Some(p) = self.tab_profile(&key) else { return };
        match event {
            Event::Connected => {
                if let Some(tab) = self.tabs.borrow_mut().get_mut(&key) {
                    tab.awaiting_picture = Some(Instant::now());
                }
                self.offer_clipboard();
                self.wait_for_picture(key.clone());
                self.share_keys(id);
                self.spread(&key, false);
                self.refresh_tab(&key);
                self.rebuild_rows();
            }
            Event::Cert { host, port, common_name, issuer, fingerprint, changed, old_fingerprint, mismatch, gateway } => {
                self.ask_certificate(&key, &p, CertInfo { host, port, common_name, issuer, fingerprint, changed, old_fingerprint, mismatch, gateway })
            }
            Event::Auth { reason, username, domain } => self.ask_sign_in(&key, &p, reason, &username, &domain),
            Event::RemoteClipboard { text } => self.remote_clipboard(&key, text),
            Event::RemoteFiles { paths } => self.remote_files(&key, &paths),
            Event::TypeRefused { count } => {
                if let Some(tab) = self.tabs.borrow_mut().get_mut(&key) {
                    tab.type_refused = true;
                }
                let what = if count == 1 { "1 character that isn't".to_string() } else { format!("{count} characters that aren't") };
                self.alert(
                    "Couldn't Type the Desktop Login",
                    &format!(
                        "This server doesn't accept Unicode key presses, so PlainRDP can only type the characters of a US keyboard, \
                         and the login has {what} among them. Nothing was typed."
                    ),
                );
            }
            Event::Ended { error, info } => {
                let log = std::fs::read_to_string(freerdp::log_path(&p.name)).unwrap_or_default();
                let ending = freerdp::classify_names(&error, &info, &log, &p.host);
                self.session_finished(&key, &p, ending);
            }
            Event::BadArgs => self.session_finished(
                &key,
                &p,
                Ending::Error {
                    title: "Invalid Settings".into(),
                    message: "FreeRDP didn't accept this connection's settings. Check the extra FreeRDP arguments under Advanced.".into(),
                    auth: false,
                },
            ),
            Event::Lost => self.session_finished(
                &key,
                &p,
                Ending::Error {
                    title: "Session Crashed".into(),
                    message: "The FreeRDP session process stopped unexpectedly. Other sessions aren't affected. The session log may say why.".into(),
                    auth: false,
                },
            ),
        }
    }

    fn session_finished(self: &Rc<Self>, key: &str, p: &Profile, ending: Ending) {
        self.gather(key);
        self.embedded.borrow_mut().remove(key);
        if let Some(tab) = self.tabs.borrow_mut().get_mut(key) {
            tab.awaiting_picture = None;
            tab.keys = None;
        }
        // The profile as it is now, if it was edited meanwhile.
        let p = self.profile_by_key(key).unwrap_or_else(|| p.clone());
        self.report(&p, ending);
    }

    /// Keeps "Connecting…" up until the desktop shows more than one colour,
    /// or PICTURE_WAIT passes.
    fn wait_for_picture(self: &Rc<Self>, key: String) {
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(200), move || {
            let Some(this) = weak.upgrade() else { return glib::ControlFlow::Break };
            let session = this.embedded.borrow().get(&key).cloned();
            let started = this.tabs.borrow().get(&key).and_then(|t| t.awaiting_picture);
            let (Some(session), Some(started)) = (session, started) else { return glib::ControlFlow::Break };
            if !session.is_blank() || started.elapsed() > PICTURE_WAIT {
                if let Some(tab) = this.tabs.borrow_mut().get_mut(&key) {
                    tab.awaiting_picture = None;
                }
                this.refresh_tab(&key);
                this.rebuild_overview();
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
    }

    /// Full screen on or off. A tab in the main window goes to a window of
    /// its own, full screen, and comes back when it leaves full screen. It's
    /// on all monitors if the connection says so.
    fn toggle_full_screen(self: &Rc<Self>, key: &str) {
        if self.is_everywhere(key) {
            return self.leave_everywhere(key);
        }
        let window = self.tab_window(key).and_downcast::<gtk::Window>();
        let all = self.tab_profile(key).is_some_and(|p| p.screen == ScreenMode::AllMonitors && self.can_be_everywhere(&p));
        if all && !window.is_some_and(|w| w.is_fullscreen()) {
            return self.go_everywhere(key, self.place_in_main(key));
        }
        if self.has_tab_in_main(key) {
            return self.detach(key, true, self.place_in_main(key));
        }
        if let Some(window) = self.tab_window(key).and_downcast::<gtk::Window>() {
            if window.is_fullscreen() {
                window.unfullscreen();
            } else {
                window.fullscreen();
            }
        }
    }

    // -- Desktop login -----------------------------------------------------------

    fn can_type_login(&self, key: &str) -> bool {
        let connected = self.embedded.borrow().get(key).is_some_and(|s| s.is_connected());
        connected && self.tab_profile(key).is_some_and(|p| p.desktop_login != crate::profile::DesktopLogin::None)
    }

    /// Types the connection's desktop login (see `DesktopLogin`) into the
    /// session, for a login screen inside the remote desktop such as GNOME's:
    /// username, Enter, a pause for the password prompt, password, Enter.
    pub(super) fn type_desktop_login(self: &Rc<Self>, key: &str) {
        let connected = self.embedded.borrow().get(key).is_some_and(|s| s.is_connected());
        if !connected {
            return;
        }
        // The connection as saved now, in case it was edited meanwhile.
        let Some(p) = self.profile_by_key(key).or_else(|| self.tab_profile(key)) else { return };
        // A password manager may wait for an unlock.
        let (weak, key) = (Rc::downgrade(self), key.to_string());
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || credentials::resolve_desktop(&p))
                .await
                .unwrap_or_else(|_| Err("Reading the desktop login failed.".into()));
            let Some(this) = weak.upgrade() else { return };
            match result {
                Ok((user, password)) => this.type_login_when_released(key, user, password, 0),
                // Signed out of Proton Pass: sign in here, then try again.
                Err(message) if crate::managers::needs_proton_sign_in(&message) => {
                    let parent = this.tab_window(&key).unwrap_or_else(|| this.window.clone().upcast());
                    let weak = Rc::downgrade(&this);
                    crate::proton::sign_in(&parent, move |ok| {
                        if let (true, Some(this)) = (ok, weak.upgrade()) {
                            this.type_desktop_login(&key);
                        }
                    });
                }
                Err(message) => this.alert("Couldn't Type the Desktop Login", &message),
            }
        });
    }

    /// Waits (up to 3 s) for the shortcut's keys to be let go, so Ctrl or
    /// Alt isn't held down remotely while typing.
    fn type_login_when_released(self: &Rc<Self>, key: String, user: Option<String>, password: String, waited: u32) {
        let held = WidgetExt::display(&self.window)
            .default_seat()
            .and_then(|s| s.keyboard())
            .map(|k| k.modifier_state())
            .is_some_and(|m| {
                m.intersects(
                    gtk::gdk::ModifierType::SHIFT_MASK
                        | gtk::gdk::ModifierType::CONTROL_MASK
                        | gtk::gdk::ModifierType::ALT_MASK
                        | gtk::gdk::ModifierType::SUPER_MASK,
                )
            });
        if held && waited < 60 {
            let weak = Rc::downgrade(self);
            glib::timeout_add_local_once(Duration::from_millis(50), move || {
                if let Some(this) = weak.upgrade() {
                    this.type_login_when_released(key, user, password, waited + 1);
                }
            });
            return;
        }
        let session = self.embedded.borrow().get(&key).cloned();
        let Some(session) = session.filter(|s| s.is_connected()) else { return };
        session.release_all();
        if let Some(tab) = self.tabs.borrow_mut().get_mut(&key) {
            tab.type_refused = false;
        }
        match user {
            Some(user) => {
                // Nothing is typed unless the password can be typed too.
                session.send(&ToHelper::TypeText { text: user, enter: true, check: Some(password.clone()) });
                // GNOME asks for the password on a second screen.
                let weak = Rc::downgrade(self);
                glib::timeout_add_local_once(Duration::from_millis(1500), move || {
                    let Some(this) = weak.upgrade() else { return };
                    let refused = this.tabs.borrow().get(&key).is_none_or(|t| t.type_refused);
                    let session = this.embedded.borrow().get(&key).cloned();
                    if let Some(s) = session.filter(|s| s.is_connected() && !refused) {
                        s.send(&ToHelper::TypeText { text: password, enter: true, check: None });
                    }
                });
            }
            None => session.send(&ToHelper::TypeText { text: password, enter: true, check: None }),
        }
    }

    fn send_to(&self, key: &str, msg: &ToHelper) {
        let session = self.embedded.borrow().get(key).cloned();
        if let Some(s) = session {
            s.send(msg);
        }
    }

    // -- Questions from a session ----------------------------------------------

    fn ask_certificate(self: &Rc<Self>, key: &str, p: &Profile, c: CertInfo) {
        self.select_tab(key);
        let whose = if c.gateway { "the Remote Desktop gateway" } else { p.name.as_str() };
        let heading = if c.changed { "Certificate Changed" } else { "Check the Certificate" };
        let mut body = if c.changed {
            format!(
                "The certificate of {whose} isn't the one it had before. This can mean someone is listening in. Only connect if you know why it changed."
            )
        } else {
            format!("PlainRDP hasn't seen the certificate of {whose} before. Check it if you can, then connect.")
        };
        if c.mismatch {
            body.push_str(&format!("\n\nIt's issued for “{}”, not “{}”.", c.common_name, c.host));
        }
        body.push_str(&format!(
            "\n\nComputer: {}:{}\nIssued for: {}\nIssued by: {}\nFingerprint: {}",
            c.host, c.port, c.common_name, c.issuer, c.fingerprint
        ));
        if c.changed && !c.old_fingerprint.is_empty() {
            body.push_str(&format!("\nBefore: {}", c.old_fingerprint));
        }
        let dialog = adw::AlertDialog::builder().heading(heading).body(body).close_response("refuse").default_response("refuse").build();
        dialog.add_responses(&[("refuse", "Don't Connect"), ("once", "Connect Once"), ("always", "Always Trust")]);
        let style = if c.changed { adw::ResponseAppearance::Destructive } else { adw::ResponseAppearance::Suggested };
        dialog.set_response_appearance("always", style);
        let parent = self.tab_window(key);
        let (weak, key) = (Rc::downgrade(self), key.to_string());
        dialog.connect_response(None, move |_, response| {
            let accept = match response {
                "always" => 1,
                "once" => 2,
                _ => 0,
            };
            if let Some(this) = weak.upgrade() {
                this.send_to(&key, &ToHelper::CertReply { accept });
            }
        });
        dialog.present(parent.as_ref());
    }

    fn ask_sign_in(self: &Rc<Self>, key: &str, p: &Profile, reason: i32, username: &str, domain: &str) {
        self.select_tab(key);
        // FreeRDP's rdp_auth_reason: 3–5 gateway, 6 smart card, 8 FIDO key.
        let pin = matches!(reason, 6 | 8);
        let (heading, body) = match reason {
            3..=5 => ("Sign In to the Gateway".to_string(), format!("The Remote Desktop gateway for {} needs a sign-in.", p.name)),
            6 => ("Smart Card PIN".to_string(), "Enter your smart card PIN.".to_string()),
            8 => ("Security Key PIN".to_string(), "Enter your security key PIN.".to_string()),
            _ => (format!("Sign In to {}", p.name), "The remote computer asked for a sign-in.".to_string()),
        };
        let user = adw::EntryRow::builder().title("Username").build();
        let shown = if domain.is_empty() { username.to_string() } else { format!("{domain}\\{username}") };
        user.set_text(&shown);
        let password = adw::PasswordEntryRow::builder().title(if pin { "PIN" } else { "Password" }).activates_default(true).build();
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
        if !pin {
            list.append(&user);
        }
        list.append(&password);
        let dialog = adw::AlertDialog::builder()
            .heading(heading)
            .body(body)
            .extra_child(&list)
            .close_response("cancel")
            .default_response("sign-in")
            .build();
        dialog.add_responses(&[("cancel", "Cancel"), ("sign-in", "Sign In")]);
        dialog.set_response_appearance("sign-in", adw::ResponseAppearance::Suggested);
        let parent = self.tab_window(key);
        let focus = password.clone();
        let (weak, key) = (Rc::downgrade(self), key.to_string());
        dialog.connect_response(None, move |_, response| {
            let Some(this) = weak.upgrade() else { return };
            let reply = if response == "sign-in" {
                let mut account = Profile::default();
                account.set_user(&user.text());
                ToHelper::AuthReply { ok: true, username: account.username, password: password.text().to_string(), domain: account.domain }
            } else {
                ToHelper::AuthReply { ok: false, username: String::new(), password: String::new(), domain: String::new() }
            };
            this.send_to(&key, &reply);
        });
        dialog.present(parent.as_ref());
        focus.grab_focus();
    }

    /// The window a tab is in.
    pub(super) fn tab_window(&self, key: &str) -> Option<gtk::Widget> {
        let page = self.tabs.borrow().get(key).map(|t| t.page.clone())?;
        self.view_of(&page).and_then(|v| v.root()).map(|r| r.upcast())
    }

    // -- Clipboard ---------------------------------------------------------------
    //
    // Only the tab on show trades clipboards with the desktop: it gets each
    // local copy, and its copies replace the local clipboard. Another session
    // gets the clipboard when its tab is shown, so a copy in one session
    // still pastes in another, but a server in the background never sees
    // what is copied meanwhile and can't replace it.

    pub(super) fn setup_clipboard(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.window.clipboard().connect_changed(move |_| {
            if let Some(this) = weak.upgrade() {
                this.offer_clipboard();
            }
        });
    }

    /// The embedded session whose tab is on show and wants the clipboard.
    fn clipboard_session(&self) -> Option<(String, Rc<Embedded>)> {
        let key = self.selected.borrow().clone()?;
        let wants = self.tab_profile(&key).is_some_and(|p| p.clipboard);
        let session = self.embedded.borrow().get(&key).cloned()?;
        (wants && session.is_connected()).then_some((key, session))
    }

    pub(super) fn offer_clipboard(self: &Rc<Self>) {
        let Some((key, session)) = self.clipboard_session() else { return };
        let clipboard = self.window.clipboard();
        // What this session copied itself needn't go back to it.
        if clipboard.is_local() && self.clip_owner.borrow().as_deref() == Some(key.as_str()) {
            return;
        }
        let formats = clipboard.formats();
        let weak = Rc::downgrade(&session);
        // Files, from a file manager: the session can paste them.
        if formats.contains_type(gdk::FileList::static_type()) {
            clipboard.read_value_async(gdk::FileList::static_type(), glib::Priority::DEFAULT, gio::Cancellable::NONE, move |result| {
                let (Some(session), Ok(value)) = (weak.upgrade(), result) else { return };
                let Ok(list) = value.get::<gdk::FileList>() else { return };
                let uris: Vec<String> = list.files().iter().filter(|f| f.path().is_some()).map(|f| f.uri().to_string()).collect();
                if uris.is_empty() {
                    return;
                }
                let files = uris.iter().map(|u| format!("{u}\r\n")).collect::<String>();
                session.send(&ToHelper::Clipboard { text: None, png: None, files: Some(files) });
            });
            return;
        }
        if !formats.contain_mime_type("text/plain;charset=utf-8") && !formats.contain_mime_type("text/plain") {
            return;
        }
        clipboard.read_text_async(gio::Cancellable::NONE, move |result| {
            let (Some(session), Ok(Some(text))) = (weak.upgrade(), result) else { return };
            session.send(&ToHelper::Clipboard { text: Some(text.to_string()), png: None, files: None });
        });
    }

    fn remote_clipboard(self: &Rc<Self>, key: &str, text: Option<String>) {
        let allowed = self.clipboard_session().is_some_and(|(k, _)| k == key);
        if let (true, Some(text)) = (allowed, text) {
            *self.clip_owner.borrow_mut() = Some(key.to_string());
            self.window.clipboard().set_text(&text);
        }
    }

    /// Files copied in the session go on the local clipboard as files, so a
    /// file manager pastes them. They're read from the server as they're
    /// pasted, so only while the session lasts.
    fn remote_files(self: &Rc<Self>, key: &str, paths: &[std::path::PathBuf]) {
        let allowed = self.clipboard_session().is_some_and(|(k, _)| k == key);
        if !allowed || paths.is_empty() {
            return;
        }
        *self.clip_owner.borrow_mut() = Some(key.to_string());
        let files: Vec<gio::File> = paths.iter().map(gio::File::for_path).collect();
        let uris: Vec<String> = files.iter().map(|f| f.uri().to_string()).collect();
        let list = gdk::FileList::from_array(&files);
        // GNOME's file managers also look for this, to tell a copy from a cut.
        let gnome = format!("copy\n{}", uris.join("\n"));
        let provider = gdk::ContentProvider::new_union(&[
            gdk::ContentProvider::for_value(&list.to_value()),
            gdk::ContentProvider::for_bytes("x-special/gnome-copied-files", &glib::Bytes::from_owned(gnome.into_bytes())),
        ]);
        if let Err(e) = self.window.clipboard().set_content(Some(&provider)) {
            eprintln!("plainrdp: couldn't put the copied files on the clipboard: {e}");
        }
    }
}

struct CertInfo {
    host: String,
    port: u16,
    common_name: String,
    issuer: String,
    fingerprint: String,
    changed: bool,
    old_fingerprint: String,
    mismatch: bool,
    gateway: bool,
}

/// Names a tab window after its tab.
fn window_title(view: &adw::TabView, name: &str) {
    if let Some(window) = view.root().and_downcast::<gtk::Window>() {
        let title = if name.is_empty() { "PlainRDP".to_string() } else { format!("{name} — PlainRDP") };
        window.set_title(Some(&title));
    }
}

/// Whether a point in a tab strip is on a tab, and not its close button.
fn on_tab(bar: &gtk::Widget, x: f64, y: f64) -> bool {
    let mut widget = bar.pick(x, y, gtk::PickFlags::DEFAULT);
    while let Some(w) = widget {
        if w.is::<gtk::Button>() {
            return false;
        }
        if w.css_name() == "tab" {
            return true;
        }
        if &w == bar {
            return false;
        }
        widget = w.parent();
    }
    false
}
