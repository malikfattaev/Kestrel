//! Searching a folder and everything in it by name. Folders are read in the background
//! and matches show as they are found.

use std::cell::RefCell;
use std::collections::VecDeque;

use gtk::prelude::*;
use gtk::{gio, glib};

/// How many folders are read in one go.
const BATCH: i32 = 200;
/// Searching stops after this many matches.
const LIMIT: u32 = 5000;
/// System folders not worth searching from the computer's top.
const SKIPPED: [&str; 4] = ["/proc", "/sys", "/dev", "/run"];

pub struct Search {
    pub results: gio::ListStore,
    cancellable: RefCell<Option<gio::Cancellable>>,
}

impl Search {
    pub fn new() -> Self {
        Self {
            results: gio::ListStore::new::<gio::FileInfo>(),
            cancellable: RefCell::default(),
        }
    }

    pub fn stop(&self) {
        if let Some(cancellable) = self.cancellable.take() {
            cancellable.cancel();
        }
    }

    /// Finds items under `root` whose names hold every word of `query`.
    pub fn start(&self, root: &gio::File, query: &str, hidden: bool) {
        self.stop();
        self.results.remove_all();
        let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        if words.is_empty() {
            return;
        }
        let cancellable = gio::Cancellable::new();
        self.cancellable.replace(Some(cancellable.clone()));
        let results = self.results.clone();
        let root = root.clone();
        glib::spawn_future_local(async move {
            let mut folders = VecDeque::from([root]);
            while let Some(folder) = folders.pop_front() {
                if cancellable.is_cancelled() || results.n_items() >= LIMIT {
                    return;
                }
                let Ok(children) = folder
                    .enumerate_children_future(
                        crate::files::ATTRIBUTES,
                        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                        glib::Priority::LOW,
                    )
                    .await
                else {
                    continue;
                };
                loop {
                    let Ok(infos) = children.next_files_future(BATCH, glib::Priority::LOW).await
                    else {
                        break;
                    };
                    if infos.is_empty() || cancellable.is_cancelled() {
                        break;
                    }
                    let mut found = Vec::new();
                    for info in infos {
                        if !hidden && crate::files::is_hidden(&info) {
                            continue;
                        }
                        let child = folder.child(info.name());
                        if info.file_type() == gio::FileType::Directory
                            && !child.path().is_some_and(|path| {
                                SKIPPED.iter().any(|skip| path.as_os_str() == *skip)
                            })
                        {
                            folders.push_back(child.clone());
                        }
                        let name = info.display_name().to_lowercase();
                        if words.iter().all(|word| name.contains(word.as_str())) {
                            info.set_attribute_object("standard::file", &child);
                            found.push(info);
                        }
                    }
                    if !cancellable.is_cancelled() {
                        results.extend_from_slice(&found);
                    }
                }
            }
        });
    }
}
