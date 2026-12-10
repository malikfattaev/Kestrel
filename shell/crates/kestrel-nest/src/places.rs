//! Where a window can be: a folder, or the installed apps. Also the names and icons of
//! well-known folders: Home, the user folders, the Trash and the computer itself.

use gtk::prelude::*;
use gtk::{gio, glib};

#[derive(Clone, Debug)]
pub enum Location {
    Folder(gio::File),
    Applications,
}

impl PartialEq for Location {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Folder(a), Self::Folder(b)) => a.equal(b),
            (Self::Applications, Self::Applications) => true,
            _ => false,
        }
    }
}

impl Location {
    pub fn folder(&self) -> Option<&gio::File> {
        match self {
            Self::Folder(folder) => Some(folder),
            Self::Applications => None,
        }
    }

    pub fn title(&self) -> String {
        match self {
            Self::Folder(folder) => name(folder),
            Self::Applications => "Applications".into(),
        }
    }
}

pub fn home() -> gio::File {
    gio::File::for_path(glib::home_dir())
}

pub fn trash() -> gio::File {
    gio::File::for_uri("trash:///")
}

/// Whether the file is in the Trash, or is the Trash.
pub fn in_trash(file: &gio::File) -> bool {
    file.has_uri_scheme("trash")
}

pub fn is_trash(file: &gio::File) -> bool {
    file.equal(&trash())
}

fn is_root(file: &gio::File) -> bool {
    file.path().is_some_and(|path| path.parent().is_none())
}

/// Where the computers and shares of the local network show.
pub fn network() -> gio::File {
    gio::File::for_uri("network:///")
}

/// Those of the user's folders that exist, in the order given.
pub fn user_folders(folders: &[glib::UserDirectory]) -> Vec<gio::File> {
    let home = glib::home_dir();
    [Desktop, Documents, Downloads, Music, Pictures, Videos]
        .into_iter()
        .filter_map(glib::user_special_dir)
        .filter(|path| path != &home && path.is_dir())
        .map(gio::File::for_path)
        .collect()
}

/// The name to show for a folder or file.
pub fn name(file: &gio::File) -> String {
    if file.equal(&home()) {
        return "Home".into();
    }
    if is_trash(file) {
        return "Trash".into();
    }
    if is_root(file) {
        return "Computer".into();
    }
    if file.equal(&network()) {
        return "Network".into();
    }
    match file.path() {
        Some(path) => glib::filename_display_basename(path).into(),
        None => file
            .basename()
            .map(|name| name.display().to_string())
            .unwrap_or_else(|| file.uri().into()),
    }
}

/// The symbolic icon for a folder in the sidebar and the path bar.
pub fn icon(file: &gio::File) -> &'static str {
    use glib::UserDirectory::*;
    if file.equal(&home()) {
        return "user-home-symbolic";
    }
    if is_trash(file) {
        return "user-trash-symbolic";
    }
    if is_root(file) {
        return "drive-harddisk-symbolic";
    }
    if file.equal(&network()) {
        return "network-workgroup-symbolic";
    }
    let path = file.path();
    let special = [
        (Desktop, "user-desktop-symbolic"),
        (Documents, "folder-documents-symbolic"),
        (Downloads, "folder-download-symbolic"),
        (Music, "folder-music-symbolic"),
        (Pictures, "folder-pictures-symbolic"),
        (Videos, "folder-videos-symbolic"),
    ];
    special
        .into_iter()
        .find(|(dir, _)| path.is_some() && glib::user_special_dir(*dir) == path)
        .map_or("folder-symbolic", |(_, icon)| icon)
}
