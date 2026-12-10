//! Previews of pictures in place of their icons. They are made off the main thread and
//! kept in the shared thumbnail cache (~/.cache/thumbnails), so other apps and later
//! visits find them ready.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

use gtk::gdk_pixbuf::Pixbuf;
use gtk::prelude::*;
use gtk::{gdk, gio, glib};

/// The size made and kept, "normal" in the shared cache: an icon's size on a HiDPI screen.
const SIZE: i32 = 128;
/// Pictures larger than this keep their icon.
const MAX_BYTES: i64 = 64 * 1024 * 1024;
/// How many previews stay in memory.
const KEEP: usize = 512;

/// How much a preview is needed by the one who asked for it.
#[derive(PartialEq, Eq)]
pub enum Need {
    /// It shows another file by now.
    Gone,
    /// It is scrolled out of sight.
    Soon,
    Now,
}

struct Request {
    key: (String, u64),
    path: PathBuf,
    cached: Option<PathBuf>,
    need: Box<dyn Fn() -> Need>,
    ready: Box<dyn FnOnce(gdk::Texture)>,
}

thread_local! {
    static CACHE: RefCell<HashMap<(String, u64), gdk::Texture>> = RefCell::default();
    static TYPES: HashSet<String> = Pixbuf::formats()
        .iter()
        .flat_map(|format| format.mime_types())
        .map(Into::into)
        .collect();
    static WAITING: RefCell<VecDeque<Request>> = RefCell::default();
    static RUNNING: Cell<usize> = const { Cell::new(0) };
}

/// The preview of a picture, if it has one: at once when ready, otherwise later through
/// `ready`, unless `need` says it is not wanted any more.
pub fn preview(
    info: &gio::FileInfo,
    need: impl Fn() -> Need + 'static,
    ready: impl FnOnce(gdk::Texture) + 'static,
) -> Option<gdk::Texture> {
    let file = crate::files::file(info)?;
    let path = file.path()?;
    let content_type = crate::files::content_type(info)?;
    if info.size() > MAX_BYTES || !TYPES.with(|types| types.contains(content_type.as_str())) {
        return None;
    }
    let key = (
        file.uri().into(),
        info.attribute_uint64("time::modified"),
    );
    if let Some(texture) = CACHE.with_borrow(|cache| cache.get(&key).cloned()) {
        return Some(texture);
    }
    let cached = info
        .attribute_byte_string("thumbnail::path-normal")
        .filter(|_| info.boolean("thumbnail::is-valid-normal"))
        .map(|path| PathBuf::from(path.as_str()));
    WAITING.with_borrow_mut(|waiting| {
        waiting.push_back(Request {
            key,
            path,
            cached,
            need: Box::new(need),
            ready: Box::new(ready),
        });
    });
    work();
    None
}

/// Makes the previews waiting, a few at a time: a picture is decoded whole, so a folder
/// of photos made all at once would take every core and a great deal of memory.
fn work() {
    let at_once = std::thread::available_parallelism().map_or(1, |cores| (cores.get() / 2).max(1));
    while RUNNING.get() < at_once {
        let Some(request) = next() else {
            return;
        };
        if let Some(texture) = CACHE.with_borrow(|cache| cache.get(&request.key).cloned()) {
            (request.ready)(texture);
            continue;
        }
        RUNNING.set(RUNNING.get() + 1);
        glib::spawn_future_local(async move {
            let Request {
                key,
                path,
                cached,
                ready,
                ..
            } = request;
            let (uri, mtime) = key.clone();
            let made = gio::spawn_blocking(move || make(&path, &uri, mtime, cached)).await;
            RUNNING.set(RUNNING.get() - 1);
            if let Ok(Some(texture)) = made {
                CACHE.with_borrow_mut(|cache| {
                    if cache.len() >= KEEP {
                        cache.clear();
                    }
                    cache.insert(key, texture.clone());
                });
                ready(texture);
            }
            work();
        });
    }
}

/// The request to work on next: the first one in sight, or else the first still wanted.
fn next() -> Option<Request> {
    WAITING.with_borrow_mut(|waiting| {
        waiting.retain(|request| (request.need)() != Need::Gone);
        let index = waiting
            .iter()
            .position(|request| (request.need)() == Need::Now)
            .unwrap_or(0);
        waiting.remove(index)
    })
}

fn make(path: &Path, uri: &str, mtime: u64, cached: Option<PathBuf>) -> Option<gdk::Texture> {
    if let Some(texture) = cached.and_then(|cached| gdk::Texture::from_filename(cached).ok()) {
        return Some(texture);
    }
    let pixbuf = Pixbuf::from_file_at_scale(path, SIZE, SIZE, true).ok()?;
    let pixbuf = pixbuf.apply_embedded_orientation().unwrap_or(pixbuf);
    store(&pixbuf, path, uri, mtime);
    Some(gdk::Texture::for_pixbuf(&pixbuf))
}

/// Saves a preview where the freedesktop.org thumbnail spec says, unless the picture is a
/// preview itself.
fn store(pixbuf: &Pixbuf, path: &Path, uri: &str, mtime: u64) {
    let folder = glib::user_cache_dir().join("thumbnails").join("normal");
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
