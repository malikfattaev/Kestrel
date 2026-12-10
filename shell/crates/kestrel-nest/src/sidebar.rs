//! The sidebar: favorite places, the folders the user added, the Trash, the computer and
//! its drives. Files dropped on a place move or copy there; on the Trash, they go to it.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::{gdk, gio, glib, graphene};

use crate::places::{self, Location};
use crate::window::Window;

#[derive(Clone)]
enum Place {
    Location(Location),
    Bookmark(gio::File, String),
    Volume(gio::Volume),
    Mount(gio::Mount),
}

impl Place {
    /// Where the place opens, once mounted.
    fn location(&self) -> Option<Location> {
        match self {
            Self::Location(location) => Some(location.clone()),
            Self::Bookmark(file, _) => Some(Location::Folder(file.clone())),
            Self::Mount(mount) => Some(Location::Folder(mount.root())),
            Self::Volume(volume) => volume
                .get_mount()
                .map(|mount| Location::Folder(mount.root())),
        }
    }
}

pub struct Sidebar {
    window: Weak<Window>,
    pub widget: gtk::ScrolledWindow,
    list: gtk::ListBox,
    rows: RefCell<Vec<(gtk::ListBoxRow, Place)>>,
    volumes: gio::VolumeMonitor,
    monitors: RefCell<Vec<gio::FileMonitor>>,
    trash_full: Cell<bool>,
    selected: RefCell<Option<Location>>,
}

impl Sidebar {
    pub fn new(window: Weak<Window>) -> Rc<Self> {
        let list = gtk::ListBox::new();
        list.add_css_class("navigation-sidebar");
        let widget = gtk::ScrolledWindow::builder()
            .child(&list)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .build();
        let sidebar = Rc::new(Self {
            window,
            widget,
            list,
            rows: RefCell::default(),
            volumes: gio::VolumeMonitor::get(),
            monitors: RefCell::default(),
            trash_full: Cell::new(false),
            selected: RefCell::default(),
        });
        sidebar.connect();
        sidebar.rebuild();
        sidebar.check_trash();
        sidebar
    }

    fn connect(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.list.connect_row_activated(move |_, row| {
            if let Some(sidebar) = weak.upgrade() {
                sidebar.activate(row);
            }
        });

        let rebuild = {
            let weak = Rc::downgrade(self);
            move || {
                if let Some(sidebar) = weak.upgrade() {
                    sidebar.rebuild();
                }
            }
        };
        let rebuild = Rc::new(rebuild);
        macro_rules! on_change {
            ($($signal:ident),*) => {$(
                let r = rebuild.clone();
                self.volumes.$signal(move |_, _| r());
            )*};
        }
        on_change!(
            connect_volume_added,
            connect_volume_removed,
            connect_volume_changed,
            connect_mount_added,
            connect_mount_removed,
            connect_mount_changed
        );

        let mut monitors = Vec::new();
        if let Ok(monitor) = gio::File::for_path(bookmarks_path())
            .monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
        {
            let r = rebuild.clone();
            monitor.connect_changed(move |_, _, _, _| r());
            monitors.push(monitor);
        }
        if let Ok(monitor) =
            places::trash().monitor_directory(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
        {
            let weak = Rc::downgrade(self);
            monitor.connect_changed(move |_, _, _, _| {
                if let Some(sidebar) = weak.upgrade() {
                    sidebar.check_trash();
                }
            });
            monitors.push(monitor);
        }
        self.monitors.replace(monitors);

        let click = gtk::GestureClick::builder()
            .button(gdk::BUTTON_SECONDARY)
            .build();
        let weak = Rc::downgrade(self);
        click.connect_pressed(move |gesture, _, x, y| {
            let Some(sidebar) = weak.upgrade() else {
                return;
            };
            let Some(row) = sidebar.list.row_at_y(y as i32) else {
                return;
            };
            gesture.set_state(gtk::EventSequenceState::Claimed);
            sidebar.show_menu(&row, x, y);
        });
        self.list.add_controller(click);
    }

    /// Whether the Trash has anything in it, for its icon.
    fn check_trash(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let info = places::trash()
                .query_info_future(
                    "trash::item-count",
                    gio::FileQueryInfoFlags::NONE,
                    glib::Priority::LOW,
                )
                .await;
            let full = info.is_ok_and(|info| info.attribute_uint32("trash::item-count") > 0);
            if let Some(sidebar) = weak.upgrade()
                && sidebar.trash_full.replace(full) != full
            {
                sidebar.rebuild();
                if let Some(window) = sidebar.window.upgrade() {
                    window.trash_changed();
                }
            }
        });
    }

    fn rebuild(&self) {
        self.list.remove_all();
        use glib::UserDirectory::{Desktop, Documents, Downloads, Music, Pictures, Videos};
        let folders = |folders: &[glib::UserDirectory]| {
            places::user_folders(folders)
                .into_iter()
                .map(|folder| Place::Location(Location::Folder(folder)))
        };
        let mut rows = Vec::new();
        let mut add = |place: Place| rows.push((self.row(&place), place));

        add(Place::Location(Location::Folder(places::home())));

        let mut favorites: Vec<Place> = folders(&[Desktop, Documents]).collect();
        favorites.push(Place::Location(Location::Applications));
        favorites.extend(folders(&[Downloads]));
        let media: Vec<Place> = folders(&[Pictures, Videos, Music]).collect();
        // Bookmarks other apps added for folders already listed show once.
        for (file, label) in bookmarks() {
            let location = Some(Location::Folder(file.clone()));
            let listed = file.equal(&places::home())
                || favorites
                    .iter()
                    .chain(&media)
                    .any(|place| place.location() == location);
            if !listed {
                favorites.push(Place::Bookmark(file, label));
            }
        }
        self.heading("Favorites");
        favorites.into_iter().for_each(&mut add);
        if !media.is_empty() {
            self.heading("Media");
            media.into_iter().for_each(&mut add);
        }

        self.heading("Locations");
        let mut locations = vec![
            Place::Location(Location::Folder(gio::File::for_path("/"))),
            Place::Location(Location::Folder(places::network())),
        ];
        for volume in self.volumes.volumes() {
            match volume.get_mount() {
                Some(mount) if is_system(&mount) => {}
                Some(mount) => locations.push(Place::Mount(mount)),
                None if volume.can_mount() => locations.push(Place::Volume(volume)),
                None => {}
            }
        }
        for mount in self.volumes.mounts() {
            if mount.volume().is_none() && !mount.is_shadowed() && !is_system(&mount) {
                locations.push(Place::Mount(mount));
            }
        }
        locations.into_iter().for_each(&mut add);

        // The Trash stands apart, at the end.
        let trash = Place::Location(Location::Folder(places::trash()));
        let row = self.row(&trash);
        row.add_css_class("apart");
        rows.push((row, trash));
        self.rows.replace(rows);
        let selected = self.selected.borrow().clone();
        if let Some(location) = selected {
            self.select(&location);
        }
    }

    fn heading(&self, title: &str) {
        let label = gtk::Label::builder().label(title).xalign(0.0).build();
        label.add_css_class("nest-heading");
        let row = gtk::ListBoxRow::builder()
            .child(&label)
            .selectable(false)
            .activatable(false)
            .focusable(false)
            .build();
        self.list.append(&row);
    }

    fn row(&self, place: &Place) -> gtk::ListBoxRow {
        let (icon, name): (gio::Icon, String) = match place {
            Place::Location(Location::Applications) => (
                gio::ThemedIcon::new("view-app-grid-symbolic").upcast(),
                "Applications".into(),
            ),
            Place::Location(Location::Folder(file)) => {
                let icon = if places::is_trash(file) && self.trash_full.get() {
                    "user-trash-full-symbolic"
                } else {
                    places::icon(file)
                };
                (gio::ThemedIcon::new(icon).upcast(), places::name(file))
            }
            Place::Bookmark(file, label) => (
                gio::ThemedIcon::new(places::icon(file)).upcast(),
                label.clone(),
            ),
            Place::Volume(volume) => (volume.symbolic_icon(), volume.name().into()),
            Place::Mount(mount) => (mount.symbolic_icon(), mount.name().into()),
        };
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        content.append(&gtk::Image::from_gicon(&icon));
        content.append(
            &gtk::Label::builder()
                .label(&name)
                .xalign(0.0)
                .hexpand(true)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build(),
        );
        let mount = match place {
            Place::Mount(mount) => Some(mount.clone()),
            _ => None,
        };
        if let Some(mount) = mount.filter(|mount| mount.can_eject() || mount.can_unmount()) {
            let eject = gtk::Button::from_icon_name("media-eject-symbolic");
            eject.add_css_class("flat");
            eject.add_css_class("eject");
            let window = self.window.clone();
            eject.connect_clicked(move |_| {
                if let Some(window) = window.upgrade() {
                    window.eject(&mount);
                }
            });
            content.append(&eject);
        }
        let row = gtk::ListBoxRow::builder().child(&content).build();
        if let Some(destination) = drop_destination(place) {
            row.add_controller(self.drop_target(destination));
        }
        self.list.append(&row);
        row
    }

    fn drop_target(&self, destination: gio::File) -> gtk::DropTarget {
        let target = gtk::DropTarget::new(
            gdk::FileList::static_type(),
            gdk::DragAction::COPY | gdk::DragAction::MOVE,
        );
        let to_trash = places::is_trash(&destination);
        target.connect_enter(move |_, _, _| {
            if to_trash {
                gdk::DragAction::MOVE
            } else {
                gdk::DragAction::COPY
            }
        });
        let window = self.window.clone();
        target.connect_drop(move |target, value, _, _| {
            let (Some(window), Ok(list)) = (window.upgrade(), value.get::<gdk::FileList>()) else {
                return false;
            };
            let files = list.files();
            if to_trash {
                window.trash_files(files);
                return true;
            }
            // Moves within a drive, copies across drives; Ctrl copies.
            let copy = target
                .current_event_state()
                .contains(gdk::ModifierType::CONTROL_MASK)
                || !files
                    .first()
                    .is_some_and(|file| same_drive(file, &destination));
            window.transfer(files, &destination, !copy);
            true
        });
        target
    }

    fn activate(&self, row: &gtk::ListBoxRow) {
        let place = self
            .rows
            .borrow()
            .iter()
            .find(|(r, _)| r == row)
            .map(|(_, place)| place.clone());
        let (Some(place), Some(window)) = (place, self.window.upgrade()) else {
            return;
        };
        match (&place, place.location()) {
            (_, Some(location)) => window.go(location),
            (Place::Volume(volume), None) => window.mount_volume(volume),
            _ => {}
        }
    }

    /// Marks the place showing, if it is in the sidebar.
    pub fn select(&self, location: &Location) {
        self.selected.replace(Some(location.clone()));
        let row = self
            .rows
            .borrow()
            .iter()
            .find(|(_, place)| place.location().as_ref() == Some(location))
            .map(|(row, _)| row.clone());
        match row {
            Some(row) => self.list.select_row(Some(&row)),
            None => self.list.unselect_all(),
        }
    }

    fn show_menu(&self, row: &gtk::ListBoxRow, x: f64, y: f64) {
        let place = self
            .rows
            .borrow()
            .iter()
            .find(|(r, _)| r == row)
            .map(|(_, place)| place.clone());
        let Some(place) = place else {
            return;
        };
        let menu = gio::Menu::new();
        if let Some(Location::Folder(folder)) = place.location() {
            menu.append_item(&item("Open in New Window", "win.open-place", &folder.uri()));
            if places::is_trash(&folder) && self.trash_full.get() {
                menu.append(Some("Empty Trash…"), Some("win.empty-trash"));
            }
        }
        if let Place::Bookmark(file, _) = &place {
            menu.append_item(&item(
                "Remove from Sidebar",
                "win.remove-bookmark",
                &file.uri(),
            ));
        }
        if menu.n_items() == 0 {
            return;
        }
        let Some(point) = self
            .list
            .compute_point(&self.widget, &graphene::Point::new(x as f32, y as f32))
        else {
            return;
        };
        crate::view::popup_menu(
            &self.widget,
            &menu,
            f64::from(point.x()),
            f64::from(point.y()),
        );
    }

    pub fn close(&self) {
        for monitor in self.monitors.take() {
            monitor.cancel();
        }
    }
}

fn item(label: &str, action: &str, uri: &str) -> gio::MenuItem {
    let item = gio::MenuItem::new(Some(label), None);
    item.set_action_and_target_value(Some(action), Some(&uri.to_variant()));
    item
}

/// Where files dropped on a place go.
fn drop_destination(place: &Place) -> Option<gio::File> {
    match place.location()? {
        Location::Folder(folder) if places::in_trash(&folder) && !places::is_trash(&folder) => None,
        Location::Folder(folder) => Some(folder),
        Location::Applications => None,
    }
}

fn same_drive(a: &gio::File, b: &gio::File) -> bool {
    use std::os::unix::fs::MetadataExt;
    let device = |file: &gio::File| {
        file.path()
            .and_then(|path| std::fs::metadata(path).ok())
            .map(|m| m.dev())
    };
    device(a).is_some() && device(a) == device(b)
}

/// The system's own mounts, such as the disk the computer starts from.
fn is_system(mount: &gio::Mount) -> bool {
    mount
        .root()
        .path()
        .is_some_and(|path| path == std::path::Path::new("/") || path.starts_with("/boot"))
}

fn bookmarks_path() -> PathBuf {
    glib::user_config_dir().join("gtk-3.0").join("bookmarks")
}

/// The folders the user added to the sidebar, shared with other apps: one "uri [label]"
/// per line.
fn bookmarks() -> Vec<(gio::File, String)> {
    let Ok(text) = std::fs::read_to_string(bookmarks_path()) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| {
            let (uri, label) = line.split_once(' ').unwrap_or((line, ""));
            if uri.is_empty() {
                return None;
            }
            let file = gio::File::for_uri(uri);
            let label = if label.trim().is_empty() {
                places::name(&file)
            } else {
                label.trim().to_owned()
            };
            Some((file, label))
        })
        .collect()
}

pub fn add_bookmark(folder: &gio::File) {
    let mut lines: Vec<String> = std::fs::read_to_string(bookmarks_path())
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect();
    let uri = folder.uri().to_string();
    if lines
        .iter()
        .any(|line| line.split(' ').next() == Some(&uri))
    {
        return;
    }
    lines.push(uri);
    write_bookmarks(&lines);
}

pub fn remove_bookmark(folder: &gio::File) {
    let uri = folder.uri().to_string();
    let lines: Vec<String> = std::fs::read_to_string(bookmarks_path())
        .unwrap_or_default()
        .lines()
        .filter(|line| line.split(' ').next() != Some(&uri))
        .map(str::to_owned)
        .collect();
    write_bookmarks(&lines);
}

fn write_bookmarks(lines: &[String]) {
    let path = bookmarks_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut text = lines.join("\n");
    text.push('\n');
    if let Err(err) = std::fs::write(&path, text) {
        eprintln!("kestrel-nest: cannot save the sidebar: {err}");
    }
}
