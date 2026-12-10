//! The items of a folder, kept up to date as files come, change and go.
//!
//! GTK has a list like this, but a file that is gone before it is read stops that list
//! for good, and programs saving through a scratch file do that all the time. It also
//! misses a file growing as it is written. This one reads every change on its own.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};

/// How many items are read in one go.
const BATCH: i32 = 500;

pub struct FolderList {
    pub items: gio::ListStore,
    attributes: &'static str,
    state: RefCell<State>,
    /// Counts the folders shown, so what is read for an earlier one is dropped.
    shown: Cell<u64>,
    on_loading: RefCell<Vec<Box<dyn Fn()>>>,
    on_error: RefCell<Vec<Box<dyn Fn()>>>,
}

#[derive(Default)]
struct State {
    file: Option<gio::File>,
    cancellable: Option<gio::Cancellable>,
    monitor: Option<gio::FileMonitor>,
    loading: bool,
    error: Option<glib::Error>,
    /// The items by their files' URIs.
    by_uri: HashMap<String, gio::FileInfo>,
    /// Files being read again, each with its latest request: an older answer never
    /// undoes what a newer change did.
    reading: HashMap<String, u64>,
    requests: u64,
    /// Files gone while the folder is first read, which the reading may still list.
    gone: HashSet<String>,
}

impl FolderList {
    pub fn new(attributes: &'static str) -> Rc<Self> {
        Rc::new(Self {
            items: gio::ListStore::new::<gio::FileInfo>(),
            attributes,
            state: RefCell::default(),
            shown: Cell::new(0),
            on_loading: RefCell::default(),
            on_error: RefCell::default(),
        })
    }

    pub fn file(&self) -> Option<gio::File> {
        self.state.borrow().file.clone()
    }

    pub fn is_loading(&self) -> bool {
        self.state.borrow().loading
    }

    pub fn error(&self) -> Option<glib::Error> {
        self.state.borrow().error.clone()
    }

    pub fn connect_loading(&self, f: impl Fn() + 'static) {
        self.on_loading.borrow_mut().push(Box::new(f));
    }

    pub fn connect_error(&self, f: impl Fn() + 'static) {
        self.on_error.borrow_mut().push(Box::new(f));
    }

    fn notify(callbacks: &RefCell<Vec<Box<dyn Fn()>>>) {
        for f in callbacks.borrow().iter() {
            f();
        }
    }

    /// Shows a folder's items, and keeps them up to date.
    pub fn set_file(self: &Rc<Self>, file: &gio::File) {
        self.shown.set(self.shown.get() + 1);
        let shown = self.shown.get();
        let cancellable = gio::Cancellable::new();
        let had_error = {
            let mut state = self.state.borrow_mut();
            if let Some(old) = state.cancellable.take() {
                old.cancel();
            }
            if let Some(monitor) = state.monitor.take() {
                monitor.cancel();
            }
            let had_error = state.error.is_some();
            *state = State {
                file: Some(file.clone()),
                cancellable: Some(cancellable.clone()),
                loading: true,
                ..State::default()
            };
            had_error
        };
        self.items.remove_all();
        // Watched from the start, so nothing that happens while reading is missed.
        if let Ok(monitor) =
            file.monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
        {
            let weak = Rc::downgrade(self);
            monitor.connect_changed(move |_, file, other, event| {
                if let Some(list) = weak.upgrade()
                    && list.shown.get() == shown
                {
                    list.changed(file, other, event);
                }
            });
            self.state.borrow_mut().monitor = Some(monitor);
        }
        Self::notify(&self.on_loading);
        if had_error {
            Self::notify(&self.on_error);
        }
        let list = Rc::downgrade(self);
        let folder = file.clone();
        let attributes = self.attributes;
        glib::spawn_future_local(async move {
            let read = read(&folder, attributes, &cancellable, |infos| {
                if let Some(list) = list.upgrade()
                    && list.shown.get() == shown
                {
                    list.add_read(&folder, infos);
                }
            })
            .await;
            let Some(list) = list.upgrade().filter(|list| list.shown.get() == shown) else {
                return;
            };
            let failed = {
                let mut state = list.state.borrow_mut();
                state.loading = false;
                state.gone.clear();
                state.error = read.err();
                state.error.is_some()
            };
            if failed {
                Self::notify(&list.on_error);
            }
            Self::notify(&list.on_loading);
        });
    }

    /// Stops following the folder.
    pub fn stop(&self) {
        self.shown.set(self.shown.get() + 1);
        let mut state = self.state.borrow_mut();
        if let Some(cancellable) = state.cancellable.take() {
            cancellable.cancel();
        }
        if let Some(monitor) = state.monitor.take() {
            monitor.cancel();
        }
    }

    /// Items read from the folder, unless a change since has them already or took them.
    fn add_read(&self, folder: &gio::File, infos: Vec<gio::FileInfo>) {
        let mut added = Vec::with_capacity(infos.len());
        {
            let mut state = self.state.borrow_mut();
            for info in infos {
                let file = folder.child(info.name());
                let uri: String = file.uri().into();
                if state.by_uri.contains_key(&uri) || state.gone.contains(&uri) {
                    continue;
                }
                info.set_attribute_object("standard::file", &file);
                state.by_uri.insert(uri, info.clone());
                added.push(info);
            }
        }
        self.items.extend_from_slice(&added);
    }

    fn changed(
        self: &Rc<Self>,
        file: &gio::File,
        other: Option<&gio::File>,
        event: gio::FileMonitorEvent,
    ) {
        use gio::FileMonitorEvent as E;
        // The folder reports changes to itself too, such as a new subfolder raising its
        // link count: it is not one of its own items.
        let Some(folder) = self.file() else {
            return;
        };
        let inside = |file: &gio::File| file.parent().is_some_and(|parent| parent.equal(&folder));
        if !inside(file) {
            return;
        }
        let other = other.filter(|other| inside(other));
        match event {
            E::Created | E::MovedIn | E::AttributeChanged | E::ChangesDoneHint => self.reread(file),
            E::Deleted | E::MovedOut => self.remove(file),
            E::Renamed => {
                self.remove(file);
                if let Some(other) = other {
                    self.reread(other);
                }
            }
            _ => {}
        }
    }

    /// Reads a file again after a change: it shows as it is now, or goes if it is gone.
    fn reread(self: &Rc<Self>, file: &gio::File) {
        let uri: String = file.uri().into();
        let request = {
            let mut state = self.state.borrow_mut();
            state.requests += 1;
            let request = state.requests;
            state.reading.insert(uri.clone(), request);
            request
        };
        let shown = self.shown.get();
        let list = Rc::downgrade(self);
        let file = file.clone();
        let attributes = self.attributes;
        glib::spawn_future_local(async move {
            let read = file
                .query_info_future(
                    attributes,
                    gio::FileQueryInfoFlags::NONE,
                    glib::Priority::DEFAULT_IDLE,
                )
                .await;
            let Some(list) = list.upgrade().filter(|list| list.shown.get() == shown) else {
                return;
            };
            {
                let mut state = list.state.borrow_mut();
                if state.reading.get(&uri) != Some(&request) {
                    return;
                }
                state.reading.remove(&uri);
            }
            match read {
                Ok(info) => {
                    info.set_attribute_object("standard::file", &file);
                    list.put(uri, info);
                }
                Err(_) => list.remove(&file),
            }
        });
    }

    /// Adds an item, or puts it in place of the one for the same file.
    fn put(&self, uri: String, info: gio::FileInfo) {
        let old = self.state.borrow_mut().by_uri.insert(uri, info.clone());
        match old.and_then(|old| self.items.find(&old)) {
            Some(position) => self.items.splice(position, 1, &[info]),
            None => self.items.append(&info),
        }
    }

    fn remove(&self, file: &gio::File) {
        let uri: String = file.uri().into();
        let old = {
            let mut state = self.state.borrow_mut();
            state.reading.remove(&uri);
            if state.loading {
                state.gone.insert(uri.clone());
            }
            state.by_uri.remove(&uri)
        };
        if let Some(position) = old.and_then(|old| self.items.find(&old)) {
            self.items.remove(position);
        }
    }
}

/// Reads a folder's items, handing them over a lot at a time.
async fn read(
    folder: &gio::File,
    attributes: &str,
    cancellable: &gio::Cancellable,
    mut lot: impl FnMut(Vec<gio::FileInfo>),
) -> Result<(), glib::Error> {
    let cancelled = || glib::Error::new(gio::IOErrorEnum::Cancelled, "Cancelled");
    let children = folder
        .enumerate_children_future(
            attributes,
            gio::FileQueryInfoFlags::NONE,
            glib::Priority::DEFAULT_IDLE,
        )
        .await?;
    loop {
        if cancellable.is_cancelled() {
            return Err(cancelled());
        }
        let infos = children
            .next_files_future(BATCH, glib::Priority::DEFAULT_IDLE)
            .await?;
        if cancellable.is_cancelled() {
            return Err(cancelled());
        }
        if infos.is_empty() {
            return Ok(());
        }
        lot(infos);
    }
}
