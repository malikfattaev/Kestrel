//! Previews in place of icons: pictures are scaled here, videos, PDFs and other documents
//! go through the thumbnailers installed on the system, as other file managers do. They
//! are made off the main thread and kept in the shared thumbnail cache
//! (~/.cache/thumbnails), so other apps and later visits find them ready.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, UNIX_EPOCH};

use gtk::gdk_pixbuf::Pixbuf;
use gtk::prelude::*;
use gtk::{gdk, gio, glib};

/// Files larger than this keep their icon.
const MAX_BYTES: i64 = 1024 * 1024 * 1024;
/// Pictures larger than this keep their icon: they are decoded whole.
const MAX_PICTURE_BYTES: i64 = 64 * 1024 * 1024;
/// A thumbnailer still busy after this long is stopped.
const TIMEOUT: Duration = Duration::from_secs(10);
/// How many previews stay in memory.
const KEEP: usize = 512;

/// The sizes the shared cache keeps: "normal" fits icons up to 128 pixels, "large" up to
/// 256, which a big icon on a HiDPI screen needs.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Flavor {
    Normal,
    Large,
}

impl Flavor {
    fn for_size(size: i32) -> Self {
        if size <= 128 {
            Self::Normal
        } else {
            Self::Large
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Large => "large",
        }
    }

    fn pixels(self) -> i32 {
        match self {
            Self::Normal => 128,
            Self::Large => 256,
        }
    }
}

/// How much a preview is needed by the one who asked for it.
#[derive(PartialEq, Eq)]
pub enum Need {
    /// It shows another file by now.
    Gone,
    /// It is scrolled out of sight.
    Soon,
    Now,
}

type Key = (String, u64, Flavor);

/// How a preview is made: a picture is scaled, anything else goes to a thumbnailer.
#[derive(Clone)]
enum Maker {
    Picture,
    Thumbnailer(String),
}

struct Request {
    key: Key,
    path: PathBuf,
    maker: Maker,
    cached: Option<PathBuf>,
    need: Box<dyn Fn() -> Need>,
    ready: Box<dyn FnOnce(gdk::Texture)>,
}

thread_local! {
    static CACHE: RefCell<HashMap<Key, gdk::Texture>> = RefCell::default();
    /// Files no preview could be made for, not to try again.
    static FAILED: RefCell<HashSet<Key>> = RefCell::default();
    static PICTURES: HashSet<String> = Pixbuf::formats()
        .iter()
        .flat_map(|format| format.mime_types())
        .map(Into::into)
        .collect();
    static THUMBNAILERS: HashMap<String, String> = thumbnailers();
    static WAITING: RefCell<VecDeque<Request>> = RefCell::default();
    static RUNNING: Cell<usize> = const { Cell::new(0) };
}

/// The preview of a file at `size` pixels, if it has one: at once when ready, otherwise
/// later through `ready`, unless `need` says it is not wanted any more.
pub fn preview(
    info: &gio::FileInfo,
    size: i32,
    need: impl Fn() -> Need + 'static,
    ready: impl FnOnce(gdk::Texture) + 'static,
) -> Option<gdk::Texture> {
    let file = crate::files::file(info)?;
    let path = file.path()?;
    let content_type = crate::files::content_type(info)?;
    let maker = if PICTURES.with(|types| types.contains(content_type.as_str())) {
        (info.size() <= MAX_PICTURE_BYTES).then_some(Maker::Picture)?
    } else {
        let exec = THUMBNAILERS.with(|all| all.get(content_type.as_str()).cloned())?;
        (info.size() <= MAX_BYTES).then_some(Maker::Thumbnailer(exec))?
    };
    let flavor = Flavor::for_size(size);
    let key = (
        file.uri().into(),
        info.attribute_uint64("time::modified"),
        flavor,
    );
    if let Some(texture) = CACHE.with_borrow(|cache| cache.get(&key).cloned()) {
        return Some(texture);
    }
    if FAILED.with_borrow(|failed| failed.contains(&key)) {
        return None;
    }
    let attribute = |name: &str| format!("thumbnail::{name}-{}", flavor.name());
    let cached = info
        .attribute_byte_string(&attribute("path"))
        .filter(|_| info.boolean(&attribute("is-valid")))
        .map(|path| PathBuf::from(path.as_str()));
    WAITING.with_borrow_mut(|waiting| {
        waiting.push_back(Request {
            key,
            path,
            maker,
            cached,
            need: Box::new(need),
            ready: Box::new(ready),
        });
    });
    work();
    None
}

/// Makes the previews waiting, a few at a time: a picture is decoded whole and a video
/// needs a decoder of its own, so a folder of them made all at once would take every
/// core and a great deal of memory.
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
                maker,
                cached,
                ready,
                ..
            } = request;
            let made = {
                let key = key.clone();
                gio::spawn_blocking(move || make(&path, &key, &maker, cached)).await
            };
            RUNNING.set(RUNNING.get() - 1);
            match made {
                Ok(Some(texture)) => {
                    CACHE.with_borrow_mut(|cache| {
                        if cache.len() >= KEEP {
                            cache.clear();
                        }
                        cache.insert(key, texture.clone());
                    });
                    ready(texture);
                }
                _ => {
                    FAILED.with_borrow_mut(|failed| failed.insert(key));
                }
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

fn make(path: &Path, key: &Key, maker: &Maker, cached: Option<PathBuf>) -> Option<gdk::Texture> {
    if let Some(texture) = cached.and_then(|cached| gdk::Texture::from_filename(cached).ok()) {
        return Some(texture);
    }
    let (uri, mtime, flavor) = key;
    if failed_before(uri, *mtime) {
        return None;
    }
    let pixels = flavor.pixels();
    let pixbuf = match maker {
        Maker::Picture => Pixbuf::from_file_at_scale(path, pixels, pixels, true).ok(),
        Maker::Thumbnailer(exec) => run_thumbnailer(exec, path, pixels),
    };
    let Some(pixbuf) = pixbuf else {
        note_failure(uri, *mtime);
        return None;
    };
    let pixbuf = pixbuf.apply_embedded_orientation().unwrap_or(pixbuf);
    let cache = glib::user_cache_dir().join("thumbnails");
    // A preview of a preview would fill the cache with itself.
    if !path.starts_with(&cache) {
        save(&pixbuf, &cache.join(flavor.name()), uri, *mtime);
    }
    Some(gdk::Texture::for_pixbuf(&pixbuf))
}

/// Runs a thumbnailer, as its .thumbnailer file says, shut in a sandbox. It reads files
/// from anywhere, a video just downloaded as well, so it gets to see the system's
/// programs and that one file only, has no network and writes nothing but its output.
fn run_thumbnailer(exec: &str, path: &Path, pixels: i32) -> Option<Pixbuf> {
    static MADE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let made = MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let scratch = glib::tmp_dir().join(format!("nest-thumbnail-{}-{made}", std::process::id()));
    std::fs::create_dir(&scratch).ok()?;
    let pixbuf = sandboxed(exec, path, &scratch, pixels)
        .and_then(|output| Pixbuf::from_file_at_scale(output, pixels, pixels, true).ok());
    let _ = std::fs::remove_dir_all(&scratch);
    pixbuf
}

/// Runs the thumbnailer on `path` with `scratch` as the one folder it can write to;
/// gives the picture it left there.
fn sandboxed(exec: &str, path: &Path, scratch: &Path, pixels: i32) -> Option<PathBuf> {
    // The file keeps its extension, which some thumbnailers go by, but not its place.
    let input = match path.extension() {
        Some(extension) => Path::new("/tmp/in").with_extension(extension),
        None => PathBuf::from("/tmp/in"),
    };
    let input_uri = gio::File::for_path(&input).uri();
    let (output_folder, output_name) = ("/tmp/out", "thumbnail.png");
    let argv: Vec<String> = glib::shell_parse_argv(exec)
        .ok()?
        .iter()
        .map(|arg| {
            let arg = arg.to_string_lossy();
            let mut expanded = String::new();
            let mut chars = arg.chars();
            while let Some(c) = chars.next() {
                if c != '%' {
                    expanded.push(c);
                    continue;
                }
                match chars.next() {
                    Some('i') => expanded.push_str(&input.to_string_lossy()),
                    Some('u') => expanded.push_str(&input_uri),
                    Some('o') => expanded.push_str(&format!("{output_folder}/{output_name}")),
                    Some('s') => expanded.push_str(&pixels.to_string()),
                    Some('%') => expanded.push('%'),
                    _ => {}
                }
            }
            expanded
        })
        .collect();

    let mut command = Command::new("bwrap");
    command
        .args(["--unshare-all", "--die-with-parent", "--chdir", "/"])
        .args(["--ro-bind", "/usr", "/usr"])
        .args(["--ro-bind-try", "/etc/ld.so.cache", "/etc/ld.so.cache"])
        .args(["--ro-bind-try", "/etc/fonts", "/etc/fonts"])
        .args(["--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp"])
        .args([
            "--setenv",
            "HOME",
            "/tmp",
            "--setenv",
            "GIO_USE_VFS",
            "local",
        ]);
    // The system's own folders, the way it has them: links into /usr, or folders.
    for folder in ["/lib", "/lib64", "/bin", "/sbin"] {
        if let Ok(target) = std::fs::read_link(folder) {
            command.arg("--symlink").arg(target).arg(folder);
        } else if Path::new(folder).is_dir() {
            command.args(["--ro-bind", folder, folder]);
        }
    }
    command.arg("--bind").arg(scratch).arg(output_folder);
    command.arg("--ro-bind").arg(path).arg(&input);
    let mut child = command
        .args(argv)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let started = Instant::now();
    let finished = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) if started.elapsed() < TIMEOUT => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break false;
            }
        }
    };
    finished.then(|| scratch.join(output_name))
}

/// Where it is noted that no preview could be made of a file, as the thumbnail spec has
/// it, so later visits do not try again.
fn failure_note(uri: &str) -> Option<PathBuf> {
    let name = glib::compute_checksum_for_string(glib::ChecksumType::Md5, uri)?;
    Some(
        glib::user_cache_dir()
            .join("thumbnails/fail/kestrel-nest")
            .join(format!("{name}.png")),
    )
}

/// Whether making a preview of the file failed before, and the file is as it was then:
/// the note carries the time the file was changed as its own.
fn failed_before(uri: &str, mtime: u64) -> bool {
    failure_note(uri)
        .and_then(|note| std::fs::metadata(note).ok()?.modified().ok())
        .is_some_and(|noted| noted == UNIX_EPOCH + Duration::from_secs(mtime))
}

fn note_failure(uri: &str, mtime: u64) {
    let Some(note) = failure_note(uri) else {
        return;
    };
    let (Some(folder), Some(blank)) = (
        note.parent(),
        Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, false, 8, 1, 1),
    ) else {
        return;
    };
    blank.fill(0);
    if save(&blank, folder, uri, mtime)
        && let Ok(note) = std::fs::File::options().write(true).open(note)
    {
        let _ = note.set_modified(UNIX_EPOCH + Duration::from_secs(mtime));
    }
}

/// The installed thumbnailers by the types they take. Those in the user's own data
/// folder come before the system's, as the freedesktop.org spec has it.
fn thumbnailers() -> HashMap<String, String> {
    let mut all = HashMap::new();
    // They only run in a sandbox.
    if glib::find_program_in_path("bwrap").is_none() {
        return all;
    }
    let folders = std::iter::once(glib::user_data_dir()).chain(glib::system_data_dirs());
    for folder in folders {
        let Ok(entries) = std::fs::read_dir(folder.join("thumbnailers")) else {
            continue;
        };
        for entry in entries.flatten() {
            let file = glib::KeyFile::new();
            if file
                .load_from_file(entry.path(), glib::KeyFileFlags::NONE)
                .is_err()
            {
                continue;
            }
            const GROUP: &str = "Thumbnailer Entry";
            let installed = file.string(GROUP, "TryExec").map_or(true, |program| {
                glib::find_program_in_path(program).is_some()
            });
            let (Ok(exec), Ok(types)) = (
                file.string(GROUP, "Exec"),
                file.string_list(GROUP, "MimeType"),
            ) else {
                continue;
            };
            if !installed {
                continue;
            }
            for content_type in types {
                all.entry(content_type.to_string())
                    .or_insert_with(|| exec.to_string());
            }
        }
    }
    all
}

/// Saves a picture in a folder of the thumbnail cache under the name and with the
/// notes the freedesktop.org thumbnail spec asks for; true if it is there.
fn save(pixbuf: &Pixbuf, folder: &Path, uri: &str, mtime: u64) -> bool {
    if std::fs::create_dir_all(folder).is_err() {
        return false;
    }
    let Some(name) = glib::compute_checksum_for_string(glib::ChecksumType::Md5, uri) else {
        return false;
    };
    let name = format!("{name}.png");
    let partial = folder.join(format!(".{name}.{}", std::process::id()));
    let mtime = mtime.to_string();
    let saved = pixbuf
        .savev(
            &partial,
            "png",
            &[("tEXt::Thumb::URI", uri), ("tEXt::Thumb::MTime", &mtime)],
        )
        .is_ok()
        && std::fs::rename(&partial, folder.join(name)).is_ok();
    if !saved {
        let _ = std::fs::remove_file(&partial);
    }
    saved
}
