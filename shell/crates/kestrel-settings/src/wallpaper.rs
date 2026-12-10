//! Wallpaper: the pictures that come with the system and the ones the user added, to pick
//! from, and a button to add another.
//!
//! The pick is org.gnome.desktop.background, which the desktop follows at once. An added
//! picture is copied to ~/.local/share/backgrounds, as GNOME does, so it stays when the
//! original goes.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use adw::prelude::*;
use gtk::gdk_pixbuf::Pixbuf;
use gtk::{Button, ContentFit, FlowBox, FlowBoxChild, Picture, SelectionMode, gdk, gio, glib};

const SCHEMA: &str = "org.gnome.desktop.background";
/// The wallpaper, and the one for the dark style, which Kestrel always uses.
const KEYS: [&str; 2] = ["picture-uri", "picture-uri-dark"];
/// Where wallpapers that come with the system are.
const SYSTEM: &str = "/usr/share/backgrounds";
/// A tile's size, in logical pixels: the screen's shape.
const TILE_WIDTH: i32 = 176;
const TILE_HEIGHT: i32 = 99;

pub fn page() -> adw::PreferencesPage {
    let settings = gio::Settings::new(SCHEMA);
    let tiles = FlowBox::builder()
        .selection_mode(SelectionMode::Single)
        .activate_on_single_click(true)
        .homogeneous(true)
        .min_children_per_line(2)
        .max_children_per_line(4)
        .column_spacing(12)
        .row_spacing(12)
        .build();
    tiles.add_css_class("wallpapers");
    // The tiles' pictures, in order.
    let shown = Rc::new(RefCell::new(show(&tiles, &settings)));
    settings.connect_changed(
        Some(KEYS[0]),
        glib::clone!(
            #[weak]
            tiles,
            #[strong]
            shown,
            move |settings, _| {
                // A picture shown already only gets selected; a new one fills the tiles again.
                let current = gio::File::for_uri(&settings.string(KEYS[0])).path();
                let index = current.and_then(|path| shown.borrow().iter().position(|p| *p == path));
                match index.and_then(|index| tiles.child_at_index(index as i32)) {
                    Some(tile) => tiles.select_child(&tile),
                    None => {
                        shown.replace(show(&tiles, settings));
                    }
                }
            }
        ),
    );
    tiles.connect_child_activated(glib::clone!(
        #[strong]
        settings,
        move |_, tile| {
            // Not borrowed while picking: the settings change refreshes the tiles.
            let path = shown.borrow().get(tile.index() as usize).cloned();
            if let Some(path) = path {
                pick(&settings, &path);
            }
        }
    ));

    let add = Button::builder()
        .label("Add Picture…")
        .halign(gtk::Align::Start)
        .build();
    add.add_css_class("pill");
    add.connect_clicked(glib::clone!(
        #[strong]
        settings,
        move |button| add_picture(button, &settings)
    ));

    let group = adw::PreferencesGroup::new();
    group.add(&tiles);
    let actions = adw::PreferencesGroup::new();
    actions.add(&add);
    let page = adw::PreferencesPage::new();
    page.add(&group);
    page.add(&actions);
    page
}

/// Fills the tiles with every wallpaper there is, the one in use selected, and returns
/// their pictures.
fn show(tiles: &FlowBox, settings: &gio::Settings) -> Vec<PathBuf> {
    tiles.remove_all();
    let current = gio::File::for_uri(&settings.string(KEYS[0])).path();
    let mut pictures = pictures_in(Path::new(SYSTEM));
    pictures.extend(pictures_in(&user_folder()));
    // One set some other way shows too.
    if let Some(current) = &current
        && !pictures.contains(current)
    {
        pictures.push(current.clone());
    }
    for path in &pictures {
        let picture = Picture::builder()
            .content_fit(ContentFit::Cover)
            .width_request(TILE_WIDTH)
            .height_request(TILE_HEIGHT)
            .can_shrink(true)
            .overflow(gtk::Overflow::Hidden)
            .build();
        picture.add_css_class("wallpaper-tile");
        let tile = FlowBoxChild::builder()
            .child(&picture)
            .tooltip_text(path.file_name().unwrap_or_default().to_string_lossy())
            .build();
        tiles.append(&tile);
        if current.as_ref() == Some(path) {
            tiles.select_child(&tile);
        }
        let path = path.clone();
        glib::spawn_future_local(glib::clone!(
            #[weak]
            picture,
            async move {
                if let Some(texture) = thumbnail(path).await {
                    picture.set_paintable(Some(&texture));
                }
            }
        ));
    }
    pictures
}

/// The pictures in a folder and the folders in it, by name.
fn pictures_in(folder: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir(folder) else {
        return found;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(pictures_in(&path));
        } else if Pixbuf::file_info(&path).is_some() {
            found.push(path);
        }
    }
    found.sort();
    found
}

fn user_folder() -> PathBuf {
    glib::user_data_dir().join("backgrounds")
}

/// The picture at `path`, decoded small for a tile, away from the window's thread.
async fn thumbnail(path: PathBuf) -> Option<gdk::Texture> {
    // Pixbufs stay on the thread that made them; their pixels can move. Twice the tile's
    // width is sharp on HiDPI screens.
    let decoded = gio::spawn_blocking(move || {
        let pixbuf = Pixbuf::from_file_at_scale(&path, TILE_WIDTH * 2, -1, true).ok()?;
        Some((
            pixbuf.width(),
            pixbuf.height(),
            pixbuf.rowstride(),
            pixbuf.has_alpha(),
            pixbuf.read_pixel_bytes(),
        ))
    })
    .await
    .ok()??;
    let (width, height, stride, has_alpha, pixels) = decoded;
    let format = if has_alpha {
        gdk::MemoryFormat::R8g8b8a8
    } else {
        gdk::MemoryFormat::R8g8b8
    };
    Some(gdk::MemoryTexture::new(width, height, format, &pixels, stride as usize).upcast())
}

fn pick(settings: &gio::Settings, path: &Path) {
    let uri = gio::File::for_path(path).uri();
    for key in KEYS {
        if let Err(err) = settings.set_string(key, &uri) {
            eprintln!("kestrel-settings: cannot set the wallpaper: {err}");
        }
    }
}

/// Asks for a picture, copies it among the user's wallpapers and uses it.
fn add_picture(button: &Button, settings: &gio::Settings) {
    let filter = gtk::FileFilter::new();
    filter.set_name(Some("Pictures"));
    filter.add_pixbuf_formats();
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&filter);
    let dialog = gtk::FileDialog::builder()
        .title("Add Picture")
        .filters(&filters)
        .initial_folder(&gio::File::for_path(
            glib::user_special_dir(glib::UserDirectory::Pictures).unwrap_or_else(glib::home_dir),
        ))
        .build();
    let window = button.root().and_downcast::<gtk::Window>();
    let settings = settings.clone();
    dialog.open(window.as_ref(), gio::Cancellable::NONE, move |chosen| {
        let Ok(source) = chosen else {
            return;
        };
        glib::spawn_future_local(async move {
            match keep(&source).await {
                Ok(path) => pick(&settings, &path),
                Err(err) => eprintln!("kestrel-settings: cannot add the picture: {err}"),
            }
        });
    });
}

/// Copies a picture among the user's wallpapers, unless it is one already, and returns
/// where it is kept.
async fn keep(source: &gio::File) -> Result<PathBuf, glib::Error> {
    let folder = user_folder();
    let (Some(path), Some(name)) = (source.path(), source.basename()) else {
        return Err(glib::Error::new(
            gio::IOErrorEnum::NotSupported,
            "not a local file",
        ));
    };
    if path.parent() == Some(folder.as_path()) {
        return Ok(path);
    }
    let folder_file = gio::File::for_path(&folder);
    if let Err(err) = folder_file.make_directory_with_parents(gio::Cancellable::NONE)
        && !err.matches(gio::IOErrorEnum::Exists)
    {
        return Err(err);
    }
    let target = folder_file.child(name);
    source
        .copy_future(
            &target,
            gio::FileCopyFlags::OVERWRITE,
            glib::Priority::DEFAULT,
        )
        .0
        .await?;
    Ok(target.path().unwrap_or_default())
}
