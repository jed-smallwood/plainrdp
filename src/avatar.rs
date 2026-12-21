//! Connection avatars, status dots and the app's stylesheet. An avatar is a
//! picture, or initials on a palette colour, in a circle.

use std::path::Path;

use adw::prelude::*;
use gtk::{gdk, pango};

use crate::profile::{PALETTE, Profile};

/// Loads the stylesheet: the palette colours plus a few classes.
pub fn load_css() {
    let mut css = String::from(include_str!("style.css"));
    for (name, (r, g, b)) in PALETTE {
        let c = |v: f64| (v * 255.0).round() as u8;
        css.push_str(&format!(".avatar-{name} {{ background-color: rgb({}, {}, {}); }}\n", c(*r), c(*g), c(*b)));
        css.push_str(&format!(".thumb-{name} {{ border-color: rgb({}, {}, {}); }}\n", c(*r), c(*g), c(*b)));
        let line = |alpha: f64| {
            let colour = format!("rgba({}, {}, {}, {alpha})", c(*r), c(*g), c(*b));
            format!("background-image: linear-gradient({colour}, {colour});")
        };
        css.push_str(&format!("tabbar tab.line-{name} {{ {} }}\n", line(0.35)));
        css.push_str(&format!("tabbar tab.line-{name}:selected {{ {} }}\n", line(1.0)));
        css.push_str(&format!(
            "tabbar tab.line-{name}:selected:backdrop, tabbar.page-shown tab.line-{name}:selected {{ {} }}\n",
            line(0.5)
        ));
    }
    let provider = gtk::CssProvider::new();
    provider.load_from_string(&css);
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(&display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }
}

/// A round avatar `size` pixels across for the connection.
pub fn avatar(p: &Profile, size: i32) -> gtk::Widget {
    build(&p.initials(), p.palette_entry().0, p.avatar_path().as_deref(), size)
}

/// A round avatar from its parts: `picture` wins over the initials.
pub fn build(initials: &str, color: &str, picture: Option<&Path>, size: i32) -> gtk::Widget {
    let frame = gtk::Box::builder()
        .width_request(size)
        .height_request(size)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .overflow(gtk::Overflow::Hidden)
        // Set, so the label inside doesn't make the avatar expand.
        .hexpand(false)
        .vexpand(false)
        .css_classes(["conn-avatar", &format!("avatar-{color}")])
        .build();
    let texture = picture.and_then(|p| gdk::Texture::from_filename(p).ok());
    match texture {
        Some(texture) => {
            let pic = gtk::Picture::builder()
                .paintable(&texture)
                .content_fit(gtk::ContentFit::Cover)
                .can_shrink(true)
                .build();
            // Over an empty box of the right size: on its own, the picture
            // would ask for its file's full size wherever there's room.
            let space = gtk::Box::builder().width_request(size).height_request(size).build();
            let sized = gtk::Overlay::builder().child(&space).build();
            sized.add_overlay(&pic);
            frame.append(&sized);
        }
        None => {
            let scale = if initials.chars().count() > 2 { 0.34 } else { 0.42 };
            let attrs = pango::AttrList::new();
            attrs.insert(pango::AttrSize::new_size_absolute((size as f64 * scale * pango::SCALE as f64) as i32));
            attrs.insert(pango::AttrInt::new_weight(pango::Weight::Semibold));
            let label = gtk::Label::builder()
                .label(initials)
                .attributes(&attrs)
                .hexpand(true)
                .halign(gtk::Align::Center)
                .valign(gtk::Align::Center)
                .build();
            frame.append(&label);
        }
    }
    frame.upcast()
}

/// How a connection is doing, shown as a coloured dot.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    Open,
    Error,
    Ended,
}

/// A status dot `size` pixels across. `ringed` draws a ring in the
/// sidebar's colour so it stands off an avatar it sits on.
pub fn dot(status: Status, size: i32, ringed: bool) -> gtk::Widget {
    let class = match status {
        Status::Open => "open",
        Status::Error => "error",
        Status::Ended => "ended",
    };
    let dot = gtk::Box::builder()
        .width_request(size)
        .height_request(size)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .css_classes(["status-dot", class])
        .build();
    if ringed {
        dot.add_css_class("ringed");
    }
    dot.upcast()
}
