//! Previews of pictures in place of their icons. They are made off the main thread and
//! kept in the shared thumbnail cache (~/.cache/thumbnails), so other apps and later
//! visits find them ready.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use gtk::gdk_pixbuf::Pixbuf;
use gtk::prelude::*;
use gtk::{gdk, gio, glib};

/// The size the cache keeps: "large", sharp on HiDPI screens.
const SIZE: i32 = 256;
/// Pictures larger than this keep their icon.
const MAX_BYTES: i64 = 64 * 1024 * 1024;
/// How many previews stay in memory.
const KEEP: usize = 512;

thread_local! {
    static CACHE: RefCell<HashMap<(String, u64), gdk::Texture>> = RefCell::default();
    static TYPES: HashSet<String> = Pixbuf::formats()
        .iter()
        .flat_map(|format| format.mime_types())
        .map(Into::into)
        .collect();
}

/// The preview of a picture, if it has one: at once when ready, otherwise later through
/// `ready`.
pub fn preview(
    info: &gio::FileInfo,
    ready: impl FnOnce(gdk::Texture) + 'static,
) -> Option<gdk::Texture> {
    let file = crate::files::file(info)?;
    let path = file.path()?;
    let content_type = crate::files::content_type(info)?;
    if info.size() > MAX_BYTES || !TYPES.with(|types| types.contains(content_type.as_str())) {
        return None;
    }
    let uri: String = file.uri().into();
    let mtime = info.attribute_uint64("time::modified");
    let key = (uri.clone(), mtime);
    if let Some(texture) = CACHE.with_borrow(|cache| cache.get(&key).cloned()) {
        return Some(texture);
    }
    let cached = info
        .attribute_byte_string("thumbnail::path")
        .filter(|_| info.boolean("thumbnail::is-valid"))
        .map(|path| PathBuf::from(path.as_str()));
    glib::spawn_future_local(async move {
        let made = gio::spawn_blocking(move || make(&path, &uri, mtime, cached)).await;
        if let Ok(Some(texture)) = made {
            CACHE.with_borrow_mut(|cache| {
                if cache.len() >= KEEP {
                    cache.clear();
                }
                cache.insert(key, texture.clone());
            });
            ready(texture);
        }
    });
    None
}

fn make(path: &Path, uri: &str, mtime: u64, cached: Option<PathBuf>) -> Option<gdk::Texture> {
    if let Some(pixbuf) = cached.and_then(|cached| Pixbuf::from_file(cached).ok()) {
        return Some(gdk::Texture::for_pixbuf(&pixbuf));
    }
    let pixbuf = Pixbuf::from_file_at_scale(path, SIZE, SIZE, true).ok()?;
    let pixbuf = pixbuf.apply_embedded_orientation().unwrap_or(pixbuf);
    store(&pixbuf, path, uri, mtime);
    Some(gdk::Texture::for_pixbuf(&pixbuf))
}

/// Saves a preview where the freedesktop.org thumbnail spec says, unless the picture is a
/// preview itself.
fn store(pixbuf: &Pixbuf, path: &Path, uri: &str, mtime: u64) {
    let folder = glib::user_cache_dir().join("thumbnails").join("large");
    if path.starts_with(glib::user_cache_dir().join("thumbnails")) {
        return;
    }
    if std::fs::create_dir_all(&folder).is_err() {
        return;
    }
    let name = glib::compute_checksum_for_string(glib::ChecksumType::Md5, uri)
        .map(|sum| format!("{sum}.png"));
    let Some(name) = name else {
        return;
    };
    let partial = folder.join(format!(".{name}.{}", std::process::id()));
    let mtime = mtime.to_string();
    let saved = pixbuf.savev(
        &partial,
        "png",
        &[("tEXt::Thumb::URI", uri), ("tEXt::Thumb::MTime", &mtime)],
    );
    if saved.is_ok() {
        let _ = std::fs::rename(&partial, folder.join(name));
    } else {
        let _ = std::fs::remove_file(&partial);
    }
}
