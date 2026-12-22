//! The widget an embedded session draws into: the remote desktop fitted to
//! the widget, centred, on black.

use std::cell::RefCell;

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, graphene, gsk};

use super::shrink::shrink;

/// Least width of a thumbnail, in logical pixels.
const THUMB_MIN_WIDTH: i32 = 280;

/// Called with the view's new size in logical pixels.
type ResizeHandler = Box<dyn Fn(i32, i32)>;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct RdpView {
        pub texture: RefCell<Option<gdk::Texture>>,
        pub on_resize: RefCell<Option<ResizeHandler>>,
        pub size: std::cell::Cell<(i32, i32)>,
        /// Width over height for a thumbnail, which asks for its height
        /// from its width; 0 for the desktop itself, which takes any size.
        pub aspect: std::cell::Cell<f64>,
        /// The texture shrunk to a thumbnail's size on screen.
        pub small: RefCell<Option<gdk::Texture>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for RdpView {
        const NAME: &'static str = "PlainRdpView";
        type Type = super::RdpView;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for RdpView {}

    impl WidgetImpl for RdpView {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            let (w, h) = (widget.width() as f32, widget.height() as f32);
            snapshot.append_color(&gdk::RGBA::BLACK, &graphene::Rect::new(0.0, 0.0, w, h));
            let Some(texture) = self.texture.borrow().clone() else { return };
            let Some(fit) = widget.fit() else { return };
            // GTK scales a texture to its size in logical pixels, losing
            // detail on a HiDPI screen, so this draws in the screen's own.
            let scale = widget.native().map_or(1.0, |n| n.surface().map_or(1.0, |s| s.scale())) as f32;
            let (w, h) = (fit.width() * scale, fit.height() * scale);
            snapshot.save();
            snapshot.scale(1.0 / scale, 1.0 / scale);
            let (x, y) = ((fit.x() * scale).round(), (fit.y() * scale).round());
            if self.aspect.get() > 0.0 && w < texture.width() as f32 {
                let (w, h) = (w.round().max(1.0), h.round().max(1.0));
                let mut small = self.small.borrow_mut();
                let small = match &mut *small {
                    Some(s) if (s.width(), s.height()) == (w as i32, h as i32) => s,
                    small => small.insert(shrink(&texture, w as usize, h as usize)),
                };
                snapshot.append_texture(small, &graphene::Rect::new(x, y, w, h));
            } else {
                // Whole-pixel scaling stays sharp without smoothing.
                let ratio = w / texture.width() as f32;
                let filter = if (ratio - ratio.round()).abs() < 0.01 && ratio >= 1.0 {
                    gsk::ScalingFilter::Nearest
                } else {
                    gsk::ScalingFilter::Linear
                };
                snapshot.append_scaled_texture(&texture, filter, &graphene::Rect::new(x, y, w, h));
            }
            snapshot.restore();
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            self.parent_size_allocate(width, height, baseline);
            if self.size.get() != (width, height) {
                self.size.set((width, height));
                if let Some(f) = &*self.on_resize.borrow() {
                    f(width, height);
                }
            }
        }

        fn request_mode(&self) -> gtk::SizeRequestMode {
            if self.aspect.get() > 0.0 { gtk::SizeRequestMode::HeightForWidth } else { gtk::SizeRequestMode::ConstantSize }
        }

        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            let aspect = self.aspect.get();
            if aspect <= 0.0 {
                return (0, 0, -1, -1);
            }
            match orientation {
                gtk::Orientation::Horizontal => (THUMB_MIN_WIDTH, THUMB_MIN_WIDTH, -1, -1),
                _ => {
                    let width = if for_size > 0 { for_size } else { THUMB_MIN_WIDTH };
                    let h = (width as f64 / aspect).round() as i32;
                    (h, h, -1, -1)
                }
            }
        }
    }
}

glib::wrapper! {
    pub struct RdpView(ObjectSubclass<imp::RdpView>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for RdpView {
    fn default() -> Self {
        glib::Object::builder().property("focusable", true).property("hexpand", true).property("vexpand", true).build()
    }
}

impl RdpView {
    /// A picture of a session for the Overview: 16:10, fitted to its width,
    /// taking no input.
    pub fn thumbnail() -> Self {
        let view: Self = glib::Object::builder().property("can-target", false).property("hexpand", true).build();
        view.imp().aspect.set(1.6);
        view
    }

    pub fn set_texture(&self, texture: Option<gdk::Texture>) {
        *self.imp().texture.borrow_mut() = texture;
        *self.imp().small.borrow_mut() = None;
        self.queue_draw();
    }

    /// Holds a frame to show when the view is next drawn, without asking
    /// for a redraw now (the view is out of sight).
    pub fn keep_texture(&self, texture: gdk::Texture) {
        *self.imp().texture.borrow_mut() = Some(texture);
        *self.imp().small.borrow_mut() = None;
    }

    pub fn texture(&self) -> Option<gdk::Texture> {
        self.imp().texture.borrow().clone()
    }

    /// Calls `f` with the widget's size whenever it changes.
    pub fn on_resize(&self, f: impl Fn(i32, i32) + 'static) {
        *self.imp().on_resize.borrow_mut() = Some(Box::new(f));
    }

    /// Where the desktop is drawn: as large as fits, keeping its shape.
    fn fit(&self) -> Option<graphene::Rect> {
        let texture = self.imp().texture.borrow().clone()?;
        let (w, h) = (self.width() as f32, self.height() as f32);
        let (tw, th) = (texture.width() as f32, texture.height() as f32);
        if w <= 0.0 || h <= 0.0 || tw <= 0.0 || th <= 0.0 {
            return None;
        }
        let s = (w / tw).min(h / th);
        let (fw, fh) = (tw * s, th * s);
        Some(graphene::Rect::new(((w - fw) / 2.0).round(), ((h - fh) / 2.0).round(), fw, fh))
    }

    /// A point in the widget as a desktop pixel, clamped to the desktop.
    pub fn to_remote(&self, x: f64, y: f64) -> Option<(u16, u16)> {
        let texture = self.imp().texture.borrow().clone()?;
        let fit = self.fit()?;
        let (tw, th) = (texture.width() as f64, texture.height() as f64);
        let rx = ((x - fit.x() as f64) / fit.width() as f64 * tw).clamp(0.0, tw - 1.0);
        let ry = ((y - fit.y() as f64) / fit.height() as f64 * th).clamp(0.0, th - 1.0);
        Some((rx as u16, ry as u16))
    }
}
