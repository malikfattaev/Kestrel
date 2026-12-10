//! Nest, Kestrel's file manager: folders as a grid of icons or a list, a sidebar of places
//! and drives, every installed app, search, and file operations that show their progress
//! and can be undone. Other apps reach it through org.freedesktop.FileManager1.

mod apps;
mod clipboard;
mod dbus;
mod dialogs;
mod files;
mod folder;
mod ops;
mod pathbar;
mod places;
mod properties;
mod rename;
mod search;
mod sidebar;
mod thumbs;
mod view;
mod window;

use std::time::Duration;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

const APP_ID: &str = "org.kestrel.Nest";
/// Started by D-Bus to show something, Nest waits this long for it to be asked.
const IDLE: Duration = Duration::from_secs(10);

/// Shortcuts that work anywhere in a window.
const ACCELS: [(&str, &[&str]); 18] = [
    ("app.new-window", &["<Control>n"]),
    ("win.close", &["<Control>w"]),
    ("win.new-tab", &["<Control>t"]),
    ("win.next-tab", &["<Control>Tab", "<Control>Page_Down"]),
    (
        "win.previous-tab",
        &[
            "<Control><Shift>Tab",
            "<Control><Shift>ISO_Left_Tab",
            "<Control>Page_Up",
        ],
    ),
    ("win.back", &["<Alt>Left", "Back"]),
    ("win.forward", &["<Alt>Right", "Forward"]),
    ("win.up", &["<Alt>Up"]),
    ("win.home", &["<Alt>Home"]),
    ("win.location", &["<Control>l"]),
    ("win.search", &["<Control>f"]),
    ("win.show-hidden", &["<Control>h"]),
    ("win.new-folder", &["<Control><Shift>n"]),
    ("win.view::grid", &["<Control>1"]),
    ("win.view::list", &["<Control>2"]),
    (
        "win.zoom-in",
        &["<Control>plus", "<Control>equal", "<Control>KP_Add"],
    ),
    ("win.zoom-out", &["<Control>minus", "<Control>KP_Subtract"]),
    ("win.zoom-reset", &["<Control>0", "<Control>KP_0"]),
];

fn main() -> glib::ExitCode {
    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_OPEN)
        .build();
    app.set_inactivity_timeout(IDLE.as_millis() as u32);
    app.connect_startup(startup);
    app.connect_activate(|app| {
        window::open_folder(app, &places::home());
    });
    app.connect_open(|app, files, _| window::open_paths(app, files.to_vec()));
    app.run()
}

fn startup(app: &adw::Application) {
    let provider = gtk::CssProvider::new();
    provider.load_from_string(include_str!("style.css"));
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
    let new_window = gio::SimpleAction::new("new-window", None);
    new_window.connect_activate(glib::clone!(
        #[weak]
        app,
        move |_, _| {
            window::open_folder(&app, &places::home());
        }
    ));
    app.add_action(&new_window);
    for (action, keys) in ACCELS {
        app.set_accels_for_action(action, keys);
    }
    dbus::serve(app);
}
