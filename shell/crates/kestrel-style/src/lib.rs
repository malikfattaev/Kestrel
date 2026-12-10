//! Shared look and feel for every Kestrel shell component.

mod reorder;
pub mod wallpaper;

pub use reorder::Reorder;

use gtk::gdk::Display;
use gtk::prelude::*;
use gtk::{CssProvider, Image, gio};

/// Space between the taskbar and the screen edges. Popovers and the start menu keep the
/// same distance above the bar.
pub const TASKBAR_MARGIN: i32 = 8;
/// Space between the taskbar and maximized windows above it.
pub const TASKBAR_WINDOW_GAP: i32 = 3;

const CSS: &str = include_str!("style.css");

/// Links gtk4-layer-shell ahead of every other library of the program that calls this, at
/// the top of its main file. The library stands in for functions of libwayland-client,
/// which only works if it is loaded first; left to the linker, the order changes with the
/// code, and the program's panels then open as ordinary windows.
#[macro_export]
macro_rules! link_layer_shell_first {
    () => {
        #[link(name = "gtk4-layer-shell")]
        unsafe extern "C" {}
    };
}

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

/// An app's icon, `size` pixels wide, or a generic one when the app has none.
pub fn app_icon(app: &impl IsA<gio::AppInfo>, size: i32) -> Image {
    let image = app.icon().map_or_else(
        || Image::from_icon_name("application-x-executable"),
        |icon| Image::from_gicon(&icon),
    );
    image.set_pixel_size(size);
    image
}
