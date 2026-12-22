//! A layout that asks for all the width there is. A header bar centres its
//! title and gives it equal room on both sides; one that wants every pixel
//! instead fills the space between the buttons at each end.

use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::glib;

/// More than any window's width.
const WIDEST: i32 = 16384;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Fill;

    #[glib::object_subclass]
    impl ObjectSubclass for Fill {
        const NAME: &'static str = "PlainRdpFill";
        type Type = super::Fill;
        type ParentType = gtk::LayoutManager;
    }

    impl ObjectImpl for Fill {}

    impl LayoutManagerImpl for Fill {
        fn measure(&self, widget: &gtk::Widget, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            let Some(child) = widget.first_child() else { return (0, 0, -1, -1) };
            let (min, natural, _, _) = child.measure(orientation, for_size);
            match orientation {
                gtk::Orientation::Horizontal => (min, WIDEST, -1, -1),
                _ => (min, natural, -1, -1),
            }
        }

        fn allocate(&self, widget: &gtk::Widget, width: i32, height: i32, baseline: i32) {
            if let Some(child) = widget.first_child() {
                child.allocate(width, height, baseline, None);
            }
        }
    }
}

glib::wrapper! {
    pub struct Fill(ObjectSubclass<imp::Fill>) @extends gtk::LayoutManager;
}

/// `child` in a box that asks for all the width there is.
pub fn fill(child: &impl IsA<gtk::Widget>) -> adw::Bin {
    let bin = adw::Bin::builder().child(child).hexpand(true).build();
    bin.set_layout_manager(Some(glib::Object::new::<Fill>()));
    bin
}
