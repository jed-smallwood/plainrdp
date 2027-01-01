//! A session on all monitors: a full-screen window on each, showing its part
//! of one big desktop. The tab's own window is one of them, and its monitor
//! the primary one.

use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gdk, glib};

use super::Window;
use crate::profile::Profile;
use crate::rdp::ipc::Display;
use crate::rdp::session::{Place, lay_out};
use crate::rdp::view::RdpView;

/// How long monitors get to settle after one comes or goes.
const MONITORS_DELAY: Duration = Duration::from_millis(700);

/// Where a tab on all monitors is.
#[derive(Default)]
pub(super) struct Everywhere {
    /// The monitor of the tab's own window; None if it isn't on all of them.
    main: Option<gdk::Monitor>,
    /// The windows on the others.
    others: Vec<(gdk::Monitor, gtk::Window, RdpView)>,
}

fn monitors() -> Vec<gdk::Monitor> {
    let Some(display) = gdk::Display::default() else { return Vec::new() };
    display.monitors().iter::<gdk::Monitor>().flatten().filter(|m| m.is_valid()).collect()
}

/// The monitor a window is on, or else any.
fn monitor_of(window: &gtk::Widget) -> Option<gdk::Monitor> {
    let surface = window.native().and_then(|n| n.surface());
    surface.and_then(|s| s.display().monitor_at_surface(&s)).or_else(|| monitors().into_iter().next())
}

impl Window {
    /// Whether a connection's desktop can be on all monitors: there are
    /// several, and it isn't of a fixed size.
    pub(super) fn can_be_everywhere(&self, p: &Profile) -> bool {
        p.follows_tab() && monitors().len() > 1
    }

    pub(super) fn is_everywhere(&self, key: &str) -> bool {
        self.tabs.borrow().get(key).is_some_and(|t| t.everywhere.main.is_some())
    }

    /// Puts a tab on all monitors, full screen. Its own window goes on the
    /// monitor it's on now.
    pub(super) fn go_everywhere(self: &Rc<Self>, key: &str, home: Option<i32>) {
        let Some(main) = self.tab_window(key).and_then(|w| monitor_of(&w)) else { return };
        if self.has_tab_in_main(key) {
            self.detach(key, true, home);
        }
        if let Some(tab) = self.tabs.borrow_mut().get_mut(key) {
            tab.everywhere.main = Some(main.clone());
        }
        if let Some(window) = self.tab_window(key).and_downcast::<gtk::Window>() {
            window.fullscreen_on_monitor(&main);
        }
        self.spread(key, false);
    }

    /// Takes a tab off the other monitors and out of full screen.
    pub(super) fn leave_everywhere(self: &Rc<Self>, key: &str) {
        self.stop_everywhere(key);
        if let Some(window) = self.tab_window(key).and_downcast::<gtk::Window>() {
            window.unfullscreen();
            window.present();
        }
        if let Some(session) = self.embedded.borrow().get(key) {
            session.view.grab_focus();
        }
    }

    /// The same, when its window has left full screen or is closing.
    pub(super) fn stop_everywhere(self: &Rc<Self>, key: &str) {
        if let Some(tab) = self.tabs.borrow_mut().get_mut(key) {
            tab.everywhere.main = None;
        }
        self.gather(key);
    }

    /// Closes the windows on other monitors, such as when the session ends.
    pub(super) fn gather(&self, key: &str) {
        let others = self.tabs.borrow_mut().get_mut(key).map(|t| std::mem::take(&mut t.everywhere.others));
        let session = self.embedded.borrow().get(key).cloned();
        if let Some(session) = session {
            session.set_places(Vec::new());
        }
        for (_, window, _) in others.into_iter().flatten() {
            window.destroy();
        }
    }

    /// What to ask for when connecting, if that's more than the tab.
    pub(super) fn displays_to_start_on(&self, key: &str) -> Vec<Display> {
        let main = self.tabs.borrow().get(key).and_then(|t| t.everywhere.main.clone());
        main.map(|main| lay_out(&in_order(&main).into_iter().map(|m| (m, None)).collect::<Vec<_>>())).unwrap_or_default()
    }

    /// Gives every monitor its window, once connected, and takes away those
    /// of monitors that are gone. Says if windows are where they're staying,
    /// and not just being opened.
    pub(super) fn spread(self: &Rc<Self>, key: &str, settled: bool) {
        let Some(session) = self.embedded.borrow().get(key).cloned().filter(|s| s.is_connected()) else { return };
        let (main, name) = {
            let tabs = self.tabs.borrow();
            let Some(tab) = tabs.get(key) else { return };
            let Some(main) = tab.everywhere.main.clone() else { return };
            (main, tab.profile.name.clone())
        };
        // When a monitor goes or changes, GNOME may move windows to another,
        // and doesn't move them back while they're full screen. So the tab's
        // is where it is now, and others are opened anew.
        let own = self.tab_window(key).filter(|_| settled).and_then(|w| monitor_of(&w));
        let Some(main) = own.or(Some(main).filter(|m| m.is_valid())) else { return };
        let wanted = in_order(&main);
        let had = {
            let mut tabs = self.tabs.borrow_mut();
            let Some(tab) = tabs.get_mut(key) else { return };
            tab.everywhere.main = Some(main.clone());
            std::mem::take(&mut tab.everywhere.others)
        };
        let (mut have, gone): (Vec<_>, Vec<_>) = had
            .into_iter()
            .partition(|(m, w, _)| m != &main && wanted.contains(m) && monitor_of(w.upcast_ref()).as_ref() == Some(m));
        let mut others = Vec::new();
        for monitor in wanted.into_iter().skip(1) {
            let known = have.iter().position(|(m, ..)| m == &monitor).map(|i| have.swap_remove(i));
            others.push(known.unwrap_or_else(|| {
                let view = session.add_view();
                let window = self.window_on(key, &name, &monitor, &view);
                (monitor, window, view)
            }));
        }
        let mut places = vec![Place { monitor: main, view: session.view.clone() }];
        places.extend(others.iter().map(|(monitor, _, view)| Place { monitor: monitor.clone(), view: view.clone() }));
        if let Some(tab) = self.tabs.borrow_mut().get_mut(key) {
            tab.everywhere.others = others;
        }
        session.set_places(places);
        // The last one opened has the keyboard.
        if let Some(window) = self.tab_window(key).and_downcast::<gtk::Window>() {
            window.present();
        }
        session.view.grab_focus();
        // Only now, or the keyboard, and the top, go to the main window.
        for (_, window, _) in gone {
            window.destroy();
        }
    }

    fn window_on(self: &Rc<Self>, key: &str, name: &str, monitor: &gdk::Monitor, view: &RdpView) -> gtk::Window {
        let window = gtk::Window::builder()
            .application(&self.window.application().expect("the window has an application"))
            .title(name)
            .child(view)
            .build();
        let id = self.tabs.borrow().get(key).map_or(0, |t| t.id);
        // Leaving full screen on one, or closing it, leaves it on all.
        let weak = Rc::downgrade(self);
        let leave = move || {
            let weak = weak.clone();
            glib::idle_add_local_once(move || {
                let Some(this) = weak.upgrade() else { return };
                if let Some(key) = this.key_of_id(id).filter(|k| this.is_everywhere(k)) {
                    this.leave_everywhere(&key);
                }
            });
        };
        let left = leave.clone();
        window.connect_fullscreened_notify(move |w| {
            if !w.is_fullscreen() {
                left();
            }
        });
        window.connect_close_request(move |_| {
            leave();
            glib::Propagation::Stop
        });
        window.fullscreen_on_monitor(monitor);
        window.present();
        window
    }

    /// Follows monitors that come, go and change.
    pub(super) fn setup_monitors(self: &Rc<Self>) {
        let Some(display) = gdk::Display::default() else { return };
        for monitor in monitors() {
            self.watch_monitor(&monitor);
        }
        let weak = Rc::downgrade(self);
        display.monitors().connect_items_changed(move |list, at, _, added| {
            let Some(this) = weak.upgrade() else { return };
            for monitor in (at..at + added).filter_map(|i| list.item(i).and_downcast::<gdk::Monitor>()) {
                this.watch_monitor(&monitor);
            }
            this.monitors_changed();
        });
    }

    fn watch_monitor(self: &Rc<Self>, monitor: &gdk::Monitor) {
        for property in ["geometry", "scale"] {
            let weak = Rc::downgrade(self);
            monitor.connect_notify_local(Some(property), move |_, _| {
                if let Some(this) = weak.upgrade() {
                    this.monitors_changed();
                }
            });
        }
    }

    fn monitors_changed(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let timer = glib::timeout_add_local_once(MONITORS_DELAY, move || {
            let Some(this) = weak.upgrade() else { return };
            this.monitors_timer.borrow_mut().take();
            let keys: Vec<String> = this.tabs.borrow().keys().cloned().collect();
            for key in keys.iter().filter(|k| this.is_everywhere(k)) {
                this.spread(key, true);
            }
        });
        if let Some(old) = self.monitors_timer.borrow_mut().replace(timer) {
            old.remove();
        }
    }
}

/// All monitors, this one first.
fn in_order(main: &gdk::Monitor) -> Vec<gdk::Monitor> {
    let others = monitors().into_iter().filter(|m| m != main);
    std::iter::once(main.clone()).chain(others).collect()
}
