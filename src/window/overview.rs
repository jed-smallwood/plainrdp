//! The Overview: the first tab of the main window, shown when no
//! connection is chosen. A grid of every open session's picture, kept up to
//! date a few times a second; click one to go to it. It can have a
//! background picture, like a desktop's, chosen with the button in its
//! corner, its right-click menu or the main menu. The PlainRDP logo sits
//! beside the button.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use super::Window;
use crate::avatar;
use crate::freerdp::Ending;
use crate::profile::Profile;
use crate::rdp::view::RdpView;

pub(super) struct Overview {
    pub root: gtk::Overlay,
    grid: gtk::FlowBox,
    background: gtk::Picture,
    veil: gtk::Box,
    /// What shows when no session is open.
    empty: adw::Bin,
}

impl Overview {
    pub fn new() -> Self {
        let background = gtk::Picture::builder().content_fit(gtk::ContentFit::Cover).can_shrink(true).visible(false).build();
        let veil = gtk::Box::builder().css_classes(["overview-veil"]).visible(false).build();
        let grid = gtk::FlowBox::builder()
            .homogeneous(true)
            .selection_mode(gtk::SelectionMode::None)
            .activate_on_single_click(true)
            .min_children_per_line(1)
            .max_children_per_line(8)
            .row_spacing(20)
            .column_spacing(20)
            .margin_top(24)
            .margin_bottom(24)
            .margin_start(24)
            .margin_end(24)
            .valign(gtk::Align::Start)
            .build();
        let scroller = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&grid).build();
        // The pictures sit over the main child, so they never set its size.
        let root = gtk::Overlay::builder().child(&gtk::Box::builder().hexpand(true).vexpand(true).build()).build();
        root.add_overlay(&background);
        root.add_overlay(&veil);
        // Under the grid, so it never covers a session, and beside the button.
        // The clamp keeps it from drawing at its pictures' full size.
        let picture = gtk::Picture::builder().alternative_text("PlainRDP").build();
        follow_colour_scheme(&picture);
        let logo = adw::Clamp::builder()
            .child(&picture)
            .maximum_size(LOGO_WIDTH)
            .tightening_threshold(LOGO_WIDTH)
            .halign(gtk::Align::End)
            .valign(gtk::Align::End)
            .margin_end(76)
            .margin_bottom(16)
            .can_target(false)
            .build();
        root.add_overlay(&logo);
        root.add_overlay(&scroller);
        let empty = adw::Bin::builder().halign(gtk::Align::Center).valign(gtk::Align::Center).build();
        root.add_overlay(&empty);
        let menu = gio::Menu::new();
        menu.append(Some("Choose Background Picture…"), Some("win.overview-background"));
        menu.append(Some("Remove Background Picture"), Some("win.remove-overview-background"));
        let button = gtk::MenuButton::builder()
            .icon_name("image-x-generic-symbolic")
            .tooltip_text("Background Picture")
            .menu_model(&menu)
            .direction(gtk::ArrowType::Up)
            .halign(gtk::Align::End)
            .valign(gtk::Align::End)
            .margin_end(18)
            .margin_bottom(18)
            .css_classes(["osd", "circular"])
            .build();
        root.add_overlay(&button);
        let overview = Self { root, grid, background, veil, empty };
        overview.load_background();
        overview
    }

    /// Shows the background picture, if one has been chosen.
    fn load_background(&self) {
        let file = background_path();
        self.background.set_filename(file.as_deref());
        self.background.set_visible(file.is_some());
        self.veil.set_visible(file.is_some());
    }
}

/// The logo's width on screen. Its pictures are twice this, for HiDPI.
const LOGO_WIDTH: i32 = 180;

/// Shows the logo made for light or dark backgrounds, whichever the app is
/// using. The veil tints a background picture to match.
fn follow_colour_scheme(logo: &gtk::Picture) {
    let texture = |png: &'static [u8]| gdk::Texture::from_bytes(&glib::Bytes::from_static(png)).ok();
    let light = texture(include_bytes!("../../data/logo/light.png"));
    let dark = texture(include_bytes!("../../data/logo/dark.png"));
    let weak = logo.downgrade();
    let update = move |style: &adw::StyleManager| {
        if let Some(logo) = weak.upgrade() {
            logo.set_paintable(if style.is_dark() { dark.as_ref() } else { light.as_ref() });
        }
    };
    let style = adw::StyleManager::default();
    update(&style);
    style.connect_dark_notify(update);
}

/// The background picture: a copy of the one chosen, named
/// `overview-background` with the original's extension.
fn background_path() -> Option<PathBuf> {
    std::fs::read_dir(crate::profile::data_dir())
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.is_file() && p.file_stem().is_some_and(|s| s == "overview-background"))
}

/// Copies the picture into PlainRDP's data folder, so it lasts if the
/// original moves.
fn set_background(src: &Path) -> Result<(), String> {
    gtk::gdk_pixbuf::Pixbuf::file_info(src).ok_or_else(|| format!("{} isn't a picture PlainRDP can show.", src.display()))?;
    let extension = src.extension().and_then(|e| e.to_str()).unwrap_or("picture").to_ascii_lowercase();
    let dir = crate::profile::data_dir();
    let copy = dir.join(format!("overview-background.{extension}"));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    if let Some(old) = background_path() {
        std::fs::remove_file(old).map_err(|e| e.to_string())?;
    }
    std::fs::copy(src, &copy).map_err(|e| format!("Couldn't copy it to {}: {e}", copy.display()))?;
    Ok(())
}

impl Window {
    pub(super) fn setup_overview(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.overview.grid.connect_child_activated(move |_, child| {
            let Some(this) = weak.upgrade() else { return };
            let key = child.widget_name().to_string();
            this.select_key(&key);
            this.select_tab(&key);
        });

        // Right-click: the background picture.
        let menu = gio::Menu::new();
        menu.append(Some("Choose Background Picture…"), Some("win.overview-background"));
        menu.append(Some("Remove Background Picture"), Some("win.remove-overview-background"));
        let popover = gtk::PopoverMenu::from_model(Some(&menu));
        popover.set_parent(&self.overview.root);
        popover.set_has_arrow(false);
        popover.set_halign(gtk::Align::Start);
        let click = gtk::GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
        click.connect_pressed(move |_, _, x, y| {
            popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
            popover.popup();
        });
        self.overview.root.add_controller(click);
    }

    /// Goes to the Overview: the sidebar lets go of its choice.
    pub(super) fn show_overview(self: &Rc<Self>) {
        self.window.present();
        *self.selected.borrow_mut() = None;
        self.rebuild_rows();
    }

    /// Fills the grid: one picture for each tab, by name.
    pub(super) fn rebuild_overview(self: &Rc<Self>) {
        let grid = &self.overview.grid;
        grid.remove_all();
        let frosted = self.overview.background.is_visible();
        let none = self.tabs.borrow().is_empty();
        self.overview.empty.set_child(none.then(|| self.empty_page()).as_ref());
        let mut tabs: Vec<(String, Profile)> = self.tabs.borrow().iter().map(|(k, t)| (k.clone(), t.profile.clone())).collect();
        tabs.sort_by_key(|(_, p)| p.name.to_lowercase());
        for (key, p) in tabs {
            let child = gtk::FlowBoxChild::builder().name(&key).tooltip_text(format!("{} — {}", p.name, p.host)).build();
            child.set_child(Some(&self.tile(&key, &p, frosted)));
            grid.append(&child);
        }
    }

    fn tile(self: &Rc<Self>, key: &str, p: &Profile, frosted: bool) -> gtk::Widget {
        let session = self.embedded.borrow().get(key).cloned();
        let starting = self.tabs.borrow().get(key).is_some_and(|t| t.starting);
        let showing = self.tabs.borrow().get(key).is_some_and(|t| t.awaiting_picture.is_none());
        let live = session.as_ref().is_some_and(|s| s.is_connected()) && showing;
        let status = if live {
            String::new()
        } else if starting || session.is_some() {
            "Connecting…".into()
        } else if self.sessions.borrow().contains_key(key) {
            "In FreeRDP's Window".into()
        } else {
            match self.endings.borrow().get(key) {
                Some(Ending::Error { title, .. }) => title.clone(),
                _ => "Disconnected".into(),
            }
        };

        let thumb = RdpView::thumbnail();
        let frame = gtk::Box::builder()
            .overflow(gtk::Overflow::Hidden)
            .css_classes(["overview-thumb", &format!("thumb-{}", p.palette_entry().0)])
            .build();
        frame.append(&thumb);
        let picture = gtk::Overlay::builder().child(&frame).build();
        // No picture (yet, or any more): who it is instead.
        if live && let Some(s) = &session {
            s.set_thumbnail(&thumb);
        } else {
            frame.add_css_class("empty");
            picture.add_overlay(&avatar::avatar(p, 64));
        }

        let name = gtk::Label::builder().label(&p.name).xalign(0.0).hexpand(true).ellipsize(gtk::pango::EllipsizeMode::End).build();
        let row = gtk::Box::builder().spacing(8).css_classes(["overview-name"]).build();
        if frosted {
            row.add_css_class("frosted");
        }
        row.append(&avatar::avatar(p, 18));
        row.append(&name);
        if !status.is_empty() {
            row.append(&gtk::Label::builder().label(&status).css_classes(["dim-label", "caption"]).build());
        }
        let tile = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).build();
        tile.append(&picture);
        tile.append(&row);
        tile.upcast()
    }

    pub(super) fn choose_overview_background(self: &Rc<Self>) {
        let filter = gtk::FileFilter::new();
        filter.set_name(Some("Pictures"));
        filter.add_pixbuf_formats();
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter);
        let dialog = gtk::FileDialog::builder().title("Choose a Picture for the Overview").filters(&filters).modal(true).build();
        let weak = Rc::downgrade(self);
        dialog.open(Some(&self.window), gio::Cancellable::NONE, move |result| {
            let (Some(this), Ok(file)) = (weak.upgrade(), result) else { return };
            let Some(path) = file.path() else { return };
            match set_background(&path) {
                Ok(()) => this.background_changed(),
                Err(e) => this.alert("Couldn't Use That Picture", &e),
            }
        });
    }

    pub(super) fn remove_overview_background(self: &Rc<Self>) {
        if let Some(old) = background_path()
            && let Err(e) = std::fs::remove_file(&old)
        {
            return self.alert("Couldn't Remove the Background", &format!("{}: {e}", old.display()));
        }
        self.background_changed();
    }

    fn background_changed(self: &Rc<Self>) {
        self.overview.load_background();
        self.update_background_actions();
        self.rebuild_overview();
    }

    /// Removing the background is offered only when there is one.
    pub(super) fn update_background_actions(&self) {
        if let Some(action) = self.window.lookup_action("remove-overview-background").and_downcast::<gio::SimpleAction>() {
            action.set_enabled(background_path().is_some());
        }
    }

    pub(super) fn alert(&self, heading: &str, body: &str) {
        let dialog = adw::AlertDialog::builder().heading(heading).body(body).build();
        dialog.add_response("close", "Close");
        dialog.present(Some(&self.window));
    }
}
