//! Searching a folder and everything in it by name. Folders are read in the background
//! and matches show as they are found.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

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
    running: Rc<Cell<bool>>,
    done: Rc<RefCell<Option<Box<dyn Fn()>>>>,
}

impl Search {
    pub fn new() -> Self {
        Self {
            results: gio::ListStore::new::<gio::FileInfo>(),
            cancellable: RefCell::default(),
            running: Rc::default(),
            done: Rc::default(),
        }
    }

    /// Whether a search is still going through folders.
    pub fn is_running(&self) -> bool {
        self.running.get()
    }

    /// Calls `done` whenever a search has gone through every folder.
    pub fn connect_done(&self, done: impl Fn() + 'static) {
        self.done.replace(Some(Box::new(done)));
    }

    pub fn stop(&self) {
        if let Some(cancellable) = self.cancellable.take() {
            cancellable.cancel();
        }
        self.running.set(false);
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
        self.running.set(true);
        let results = self.results.clone();
        let root = root.clone();
        let (running, done) = (self.running.clone(), self.done.clone());
        glib::spawn_future_local(async move {
            let mut folders = VecDeque::from([root]);
            while let Some(folder) = folders.pop_front() {
                if cancellable.is_cancelled() || results.n_items() >= LIMIT {
                    break;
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
            // A search cut short has another one running after it.
            if !cancellable.is_cancelled() {
                running.set(false);
                if let Some(done) = done.borrow().as_ref() {
                    done();
                }
            }
        });
    }
}
