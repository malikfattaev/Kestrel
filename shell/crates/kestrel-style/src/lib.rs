//! Shared look and feel for every Kestrel shell component.

use gtk::gdk::Display;
use gtk::prelude::*;
use gtk::{CssProvider, Image, gio};

/// Space between the taskbar and the screen edges. Popovers and the start menu keep the
/// same distance above the bar.
pub const TASKBAR_MARGIN: i32 = 8;
/// Space between the taskbar and maximized windows above it.
pub const TASKBAR_WINDOW_GAP: i32 = 3;

const CSS: &str = include_str!("style.css");
/// Apps whose own icon reads poorly in the shell, and the icon shown instead.
const ICON_OVERRIDES: &[(&str, &str)] = &[("org.gnome.Nautilus.desktop", "folder-blue")];

/// Installs the Kestrel stylesheet for the whole process.
pub fn load() {
    let provider = CssProvider::new();
    provider.load_from_string(CSS);
    if let Some(display) = Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}

/// An app's icon as the shell shows it, `size` pixels wide.
pub fn app_icon(app: &impl IsA<gio::AppInfo>, size: i32) -> Image {
    let id = app.id();
    let image = match ICON_OVERRIDES
        .iter()
        .find(|(app, _)| id.as_deref() == Some(*app))
    {
        Some((_, name)) => Image::from_icon_name(name),
        None => app.icon().map_or_else(
            || Image::from_icon_name("application-x-executable"),
            |icon| Image::from_gicon(&icon),
        ),
    };
    image.set_pixel_size(size);
    image
}
