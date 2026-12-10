//! The start button at the left end of the taskbar: opens the file manager at home.

use gtk::prelude::*;
use gtk::{Button, Image, gdk, gio, glib};

const ICON: &str = "kestrel-start";
const ICON_SIZE: i32 = 24;

pub fn button() -> Button {
    let icon = Image::from_icon_name(ICON);
    icon.set_pixel_size(ICON_SIZE);

    let button = Button::builder().child(&icon).tooltip_text("Files").build();
    button.add_css_class("start");
    button.connect_clicked(|_| {
        let home = gio::File::for_path(glib::home_dir());
        let context = gdk::Display::default().map(|display| display.app_launch_context());
        if let Err(err) = gio::AppInfo::launch_default_for_uri(&home.uri(), context.as_ref()) {
            eprintln!("kestrel-taskbar: cannot open the file manager: {err}");
        }
    });
    button
}
