//! Kestrel desktop: the wallpaper and the icons of the user's Desktop folder.

mod grid;
mod icons;
mod wallpaper;

kestrel_style::link_layer_shell_first!();

use gtk::prelude::*;
use gtk::{Application, glib};

fn main() -> glib::ExitCode {
    let app = Application::builder()
        .application_id("org.kestrel.Desktop")
        .build();
    app.connect_activate(|app| {
        kestrel_style::load();
        wallpaper::window(app).present();
        icons::window(app).present();
    });
    app.run()
}
