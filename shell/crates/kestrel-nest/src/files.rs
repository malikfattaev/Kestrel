//! What Nest knows about a file: the attributes it reads, how items sort, and how sizes,
//! dates and kinds read.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::HashMap;

use gtk::prelude::*;
use gtk::{gio, glib};

/// The attributes every listed file is read with.
pub const ATTRIBUTES: &str = "standard::type,standard::name,standard::display-name,\
standard::edit-name,standard::is-hidden,standard::is-backup,standard::is-symlink,\
standard::size,standard::icon,standard::content-type,standard::fast-content-type,\
standard::target-uri,time::modified,time::created,thumbnail::path-normal,thumbnail::is-valid-normal,\
thumbnail::path-large,thumbnail::is-valid-large,\
access::can-write,access::can-trash,access::can-rename,trash::orig-path,\
trash::deletion-date";

/// The file an item of a folder or search stands for.
pub fn file(info: &gio::FileInfo) -> Option<gio::File> {
    info.attribute_object("standard::file").and_downcast()
}

/// Folders, and shortcuts to places such as a network share, open in the window.
pub fn is_folder(info: &gio::FileInfo) -> bool {
    matches!(
        info.file_type(),
        gio::FileType::Directory | gio::FileType::Mountable | gio::FileType::Shortcut
    )
}

/// Where opening the item goes: a shortcut's target, or the item itself.
pub fn target(info: &gio::FileInfo) -> Option<gio::File> {
    info.attribute_string("standard::target-uri")
        .map(|uri| gio::File::for_uri(&uri))
        .or_else(|| file(info))
}

pub fn is_hidden(info: &gio::FileInfo) -> bool {
    info.is_hidden() || info.is_backup()
}

pub fn content_type(info: &gio::FileInfo) -> Option<glib::GString> {
    info.content_type()
        .or_else(|| info.attribute_string("standard::fast-content-type"))
}

thread_local! {
    static KINDS: RefCell<HashMap<String, String>> = RefCell::default();
}

/// What kind of item it is, such as "Folder" or "PNG image".
pub fn kind(info: &gio::FileInfo) -> String {
    if is_folder(info) {
        return "Folder".into();
    }
    let Some(content_type) = content_type(info) else {
        return "Document".into();
    };
    KINDS.with_borrow_mut(|kinds| {
        kinds
            .entry(content_type.to_string())
            .or_insert_with(|| capitalize(&gio::content_type_get_description(&content_type)))
            .clone()
    })
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

pub fn size(info: &gio::FileInfo) -> String {
    if is_folder(info) {
        return "--".into();
    }
    glib::format_size(info.size().max(0) as u64).into()
}

/// A date the way Finder shows it: "Today at 14:32", "Yesterday at 09:10",
/// "12 Mar at 18:00", or "12 Mar 2024" for another year.
pub fn date(time: &glib::DateTime) -> String {
    let (Ok(time), Ok(now)) = (time.to_local(), glib::DateTime::now_local()) else {
        return String::new();
    };
    let day = |time: &glib::DateTime| (time.year(), time.day_of_year());
    let format = |format: &str| time.format(format).map(Into::into).unwrap_or_default();
    let yesterday = now.add_days(-1).ok();
    if day(&time) == day(&now) {
        format("Today at %H:%M")
    } else if yesterday.as_ref().map(day) == Some(day(&time)) {
        format("Yesterday at %H:%M")
    } else if time.year() == now.year() {
        format("%-d %b at %H:%M")
    } else {
        format("%-d %b %Y")
    }
}

pub fn modified(info: &gio::FileInfo) -> String {
    info.modification_date_time()
        .map(|time| date(&time))
        .unwrap_or_default()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SortBy {
    Name,
    Modified,
    Size,
    Kind,
}

impl SortBy {
    pub const ALL: [Self; 4] = [Self::Name, Self::Modified, Self::Size, Self::Kind];

    pub fn id(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Modified => "modified",
            Self::Size => "size",
            Self::Kind => "kind",
        }
    }

    pub fn from_id(id: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|by| by.id() == id)
            .unwrap_or(Self::Name)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Name => "Name",
            Self::Modified => "Date Modified",
            Self::Size => "Size",
            Self::Kind => "Kind",
        }
    }
}

/// Folders first, then by the chosen order; names compare the way people count, so
/// "file 2" comes before "file 10".
pub fn compare(a: &gio::FileInfo, b: &gio::FileInfo, by: SortBy, descending: bool) -> Ordering {
    let folders = is_folder(b).cmp(&is_folder(a));
    if folders != Ordering::Equal {
        return folders;
    }
    let names = || {
        let (a, b) = (name_key(a), name_key(b));
        let (a, b) = (
            a.borrow::<glib::FilenameCollationKey>(),
            b.borrow::<glib::FilenameCollationKey>(),
        );
        a.cmp(&b)
    };
    let order = match by {
        SortBy::Name => Ordering::Equal,
        SortBy::Modified => a
            .attribute_uint64("time::modified")
            .cmp(&b.attribute_uint64("time::modified")),
        SortBy::Size => a.size().cmp(&b.size()),
        SortBy::Kind => kind(a).cmp(&kind(b)),
    }
    .then_with(names);
    if descending { order.reverse() } else { order }
}

/// Where a name stands among others. Sorting asks for it again and again and it is slow
/// to work out, so each item keeps its own.
fn name_key(info: &gio::FileInfo) -> glib::BoxedAnyObject {
    const KEY: &str = "nest::name-key";
    if let Some(key) = info.attribute_object(KEY).and_downcast() {
        return key;
    }
    let key = glib::BoxedAnyObject::new(glib::FilenameCollationKey::from(
        info.display_name().as_str(),
    ));
    info.set_attribute_object(KEY, &key);
    key
}

/// Splits a file name into its stem and extension, keeping ".tar.gz" and the like whole.
pub fn split_name(name: &str) -> (&str, &str) {
    let Some(dot) = name.rfind('.').filter(|&dot| dot > 0) else {
        return (name, "");
    };
    let dot = name[..dot]
        .strip_suffix(".tar")
        .filter(|stem| !stem.is_empty())
        .map_or(dot, str::len);
    name.split_at(dot)
}

/// Whether the file is an archive Nest can extract.
pub fn is_archive(content_type: &str) -> bool {
    const ARCHIVES: [&str; 11] = [
        "application/zip",
        "application/x-tar",
        "application/x-compressed-tar",
        "application/x-bzip-compressed-tar",
        "application/x-xz-compressed-tar",
        "application/x-zstd-compressed-tar",
        "application/x-7z-compressed",
        "application/vnd.rar",
        "application/x-rar",
        "application/x-cpio",
        "application/x-iso9660-image",
    ];
    ARCHIVES
        .iter()
        .any(|archive| gio::content_type_is_a(content_type, archive))
}

/// "“name”" for one item, "3 items" for more.
pub fn describe(files: &[gio::File]) -> String {
    match files {
        [file] => format!("“{}”", crate::places::name(file)),
        _ => format!("{} items", files.len()),
    }
}

#[cfg(test)]
mod tests {
    use super::split_name;

    #[test]
    fn splits_names() {
        assert_eq!(split_name("photo.jpg"), ("photo", ".jpg"));
        assert_eq!(split_name("backup.tar.gz"), ("backup", ".tar.gz"));
        assert_eq!(split_name(".bashrc"), (".bashrc", ""));
        assert_eq!(split_name("notes"), ("notes", ""));
        assert_eq!(split_name("a.b.c"), ("a.b", ".c"));
        assert_eq!(split_name(".tar.gz"), (".tar", ".gz"));
    }
}
