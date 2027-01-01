mod avatar;
mod credentials;
mod displays;
mod editor;
mod freerdp;
mod managers;
mod profile;
mod prompt;
mod proton;
mod rdp;
mod sshkeys;
mod window;

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

pub const APP_ID: &str = "io.github.jed_smallwood.PlainRDP";

fn main() -> glib::ExitCode {
    // And, run by ssh, asks its questions in the app.
    if let Some(code) = sshkeys::askpass::main() {
        return code;
    }
    // The same binary runs each embedded session's helper process.
    match std::env::args().nth(1).as_deref() {
        Some("--session") => rdp::helper::main(),
        Some("--version") => {
            println!("plainrdp {} (FreeRDP {})", env!("CARGO_PKG_VERSION"), rdp::freerdp_version());
            return glib::ExitCode::SUCCESS;
        }
        _ => {}
    }
    profile::migrate_from_old_names();
    let app = adw::Application::builder().application_id(APP_ID).build();
    app.connect_startup(|_| {
        gtk::Window::set_default_icon_name(APP_ID);
        avatar::load_css();
    });
    let main_window: Rc<RefCell<Option<Rc<window::Window>>>> = Rc::default();
    app.connect_activate(move |app| {
        let mut slot = main_window.borrow_mut();
        // The window may be hidden while sessions run; bring it back.
        if let Some(existing) = slot.as_ref()
            && !app.windows().is_empty()
        {
            existing.present();
            return;
        }
        let window = window::Window::new(app);
        window.present();
        *slot = Some(window);
    });
    app.run()
}
