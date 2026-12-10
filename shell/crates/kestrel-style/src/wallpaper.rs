//! The wallpaper picture, from the standard GNOME background setting. It is decoded at the
//! screen's size: a 4K wallpaper on a 1080p screen would otherwise hold four times the
//! memory it shows.

use std::path::Path;

use gtk::gdk_pixbuf::Pixbuf;
use gtk::prelude::*;
use gtk::{gdk, gio, glib};

pub const SCHEMA: &str = "org.gnome.desktop.background";
pub const KEY: &str = "picture-uri";

/// The wallpaper in `settings` (of `SCHEMA`), decoded for a screen, or None if it cannot
/// be read.
pub fn texture(settings: &gio::Settings, monitor: &gdk::Monitor) -> Option<gdk::Texture> {
    let path = gio::File::for_uri(&settings.string(KEY)).path()?;
    let geometry = monitor.geometry();
    let width = (f64::from(geometry.width()) * monitor.scale()).round() as i32;
    let height = (f64::from(geometry.height()) * monitor.scale()).round() as i32;
    decode(&path, width, height)
        .inspect_err(|err| eprintln!("kestrel: cannot load {}: {err}", path.display()))
        .ok()
}

/// The image at `path`, scaled down to just cover `width` × `height` pixels.
fn decode(path: &Path, width: i32, height: i32) -> Result<gdk::Texture, glib::Error> {
    let (_, image_width, image_height) = Pixbuf::file_info(path).ok_or_else(|| {
        glib::Error::new(glib::FileError::Inval, "not an image the system can read")
    })?;
    let scale = (f64::from(width) / f64::from(image_width))
        .max(f64::from(height) / f64::from(image_height))
        .min(1.0);
    let pixbuf = Pixbuf::from_file_at_scale(
        path,
        (f64::from(image_width) * scale).ceil() as i32,
        (f64::from(image_height) * scale).ceil() as i32,
        false,
    )?;
    Ok(gdk::Texture::for_pixbuf(&pixbuf))
}
