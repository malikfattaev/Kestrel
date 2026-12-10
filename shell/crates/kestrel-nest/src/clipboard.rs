//! Copy, cut and paste of files through the system clipboard, in the formats other apps
//! use: a file list, GNOME's copied-files list that tells a cut from a copy, and paths as
//! text.

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

const GNOME_FILES: &str = "x-special/gnome-copied-files";

pub fn set(clipboard: &gdk::Clipboard, files: &[gio::File], cut: bool) {
    let uris: Vec<String> = files.iter().map(|file| file.uri().into()).collect();
    let gnome = format!("{}\n{}", if cut { "cut" } else { "copy" }, uris.join("\n"));
    let paths: Vec<String> = files
        .iter()
        .map(|file| {
            file.path()
                .map_or_else(|| file.uri().into(), |path| path.display().to_string())
        })
        .collect();
    let provider = gdk::ContentProvider::new_union(&[
        gdk::ContentProvider::for_value(&gdk::FileList::from_array(files).to_value()),
        gdk::ContentProvider::for_bytes(GNOME_FILES, &glib::Bytes::from_owned(gnome.into_bytes())),
        gdk::ContentProvider::for_bytes(
            "text/plain;charset=utf-8",
            &glib::Bytes::from_owned(paths.join("\n").into_bytes()),
        ),
    ]);
    if let Err(err) = clipboard.set_content(Some(&provider)) {
        eprintln!("kestrel-nest: cannot set the clipboard: {err}");
    }
}

pub fn has_files(clipboard: &gdk::Clipboard) -> bool {
    let formats = clipboard.formats();
    formats.contain_mime_type(GNOME_FILES) || formats.contains_type(gdk::FileList::static_type())
}

/// The files on the clipboard, and whether they were cut.
pub async fn get(clipboard: &gdk::Clipboard) -> Option<(Vec<gio::File>, bool)> {
    if clipboard.formats().contain_mime_type(GNOME_FILES)
        && let Some(found) = read_gnome(clipboard).await
    {
        return Some(found);
    }
    let value = clipboard
        .read_value_future(gdk::FileList::static_type(), glib::Priority::DEFAULT)
        .await
        .ok()?;
    let files = value.get::<gdk::FileList>().ok()?.files();
    (!files.is_empty()).then_some((files, false))
}

async fn read_gnome(clipboard: &gdk::Clipboard) -> Option<(Vec<gio::File>, bool)> {
    let (stream, _) = clipboard
        .read_future(&[GNOME_FILES], glib::Priority::DEFAULT)
        .await
        .ok()?;
    let out = gio::MemoryOutputStream::new_resizable();
    out.splice_future(
        &stream,
        gio::OutputStreamSpliceFlags::CLOSE_SOURCE | gio::OutputStreamSpliceFlags::CLOSE_TARGET,
        glib::Priority::DEFAULT,
    )
    .await
    .ok()?;
    let bytes = out.steal_as_bytes();
    let text = std::str::from_utf8(&bytes).ok()?;
    let mut lines = text.lines();
    let cut = lines.next()? == "cut";
    let files: Vec<gio::File> = lines
        .filter(|line| !line.is_empty())
        .map(gio::File::for_uri)
        .collect();
    (!files.is_empty()).then_some((files, cut))
}
