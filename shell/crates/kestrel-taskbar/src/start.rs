//! The start button at the left end of the taskbar. It stands for the file manager: it
//! switches to the file manager's window, minimizes it if already in front, or opens home.

use std::rc::Rc;

use gio_unix::DesktopAppInfo;
use gtk::prelude::*;
use gtk::{Button, Image, gio, glib};

use crate::apps::{launch_context, owns};
use crate::windows::Windows;

const ICON: &str = "kestrel-start";
const ICON_SIZE: i32 = 24;

/// The app that opens folders.
pub fn file_manager() -> Option<DesktopAppInfo> {
    gio::AppInfo::default_for_type("inode/directory", false)?
        .downcast::<DesktopAppInfo>()
        .ok()
}

pub fn button(windows: Option<Rc<Windows>>) -> Button {
    let icon = Image::from_icon_name(ICON);
    icon.set_pixel_size(ICON_SIZE);

    let button = Button::builder().child(&icon).tooltip_text("Files").build();
    button.add_css_class("start");
    if let Some(windows) = &windows {
        // The file manager's windows minimize into the start button.
        windows.connect_changed(glib::clone!(
            #[weak]
            button,
            move |windows| {
                if let Some(file_manager) = file_manager() {
                    windows.minimize_into(&button, |window| owns(&file_manager, window));
                }
            }
        ));
    }
    button.connect_clicked(move |_| {
        let file_manager = file_manager();
        if let (Some(windows), Some(file_manager)) = (&windows, &file_manager)
            && windows.toggle(|window| owns(file_manager, window))
        {
            return;
        }
        let home = gio::File::for_path(glib::home_dir());
        if let Err(err) = gio::AppInfo::launch_default_for_uri(&home.uri(), Some(&launch_context()))
        {
            eprintln!("kestrel-taskbar: cannot open the file manager: {err}");
        }
    });
    button
}
