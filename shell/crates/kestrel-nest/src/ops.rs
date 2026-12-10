//! File operations: copy, move, trash, delete, restore, extract and compress. Each runs on
//! a thread of its own so windows stay responsive; it reports its progress, asks what to
//! do when a name is taken, can be cancelled, and leaves a way to undo it when it can.

use std::cell::{Cell, RefCell};
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant};

use async_channel::Sender;
use gtk::prelude::*;
use gtk::{gio, glib};

use crate::files::split_name;

/// How long an operation runs before it shows its progress.
const SHOW_AFTER: Duration = Duration::from_millis(500);
/// How often progress is reported.
const REPORT_EVERY: Duration = Duration::from_millis(60);

pub enum Job {
    Copy {
        sources: Vec<gio::File>,
        folder: gio::File,
    },
    Move {
        sources: Vec<gio::File>,
        folder: gio::File,
    },
    Duplicate(Vec<gio::File>),
    Trash(Vec<gio::File>),
    Delete(Vec<gio::File>),
    /// Items in the Trash, back to where they were.
    Restore(Vec<gio::File>),
    /// Files moved to the Trash, back from it: undoes Trash.
    Untrash(Vec<gio::File>),
    /// Files back to where they were moved from: undoes Move. Pairs of (now, before).
    MoveBack(Vec<(gio::File, gio::File)>),
    EmptyTrash,
    Extract {
        archive: gio::File,
        folder: gio::File,
    },
    Compress {
        files: Vec<gio::File>,
        folder: gio::File,
    },
    /// Files and the names they get.
    Rename(Vec<(gio::File, String)>),
}

impl Job {
    fn title(&self) -> String {
        let to = |folder: &gio::File| crate::places::name(folder);
        let items = |files: &[gio::File]| crate::files::describe(files);
        match self {
            Self::Copy { sources, folder } => {
                format!("Copying {} to “{}”", items(sources), to(folder))
            }
            Self::Move { sources, folder } => {
                format!("Moving {} to “{}”", items(sources), to(folder))
            }
            Self::Duplicate(files) => format!("Duplicating {}", items(files)),
            Self::Trash(files) => format!("Moving {} to the Trash", items(files)),
            Self::Delete(files) => format!("Deleting {}", items(files)),
            Self::Restore(files) | Self::Untrash(files) => format!("Restoring {}", items(files)),
            Self::MoveBack(pairs) => format!("Moving back {} items", pairs.len()),
            Self::EmptyTrash => "Emptying the Trash".into(),
            Self::Extract { archive, .. } => {
                format!("Extracting {}", items(std::slice::from_ref(archive)))
            }
            Self::Compress { files, .. } => format!("Compressing {}", items(files)),
            Self::Rename(pairs) => format!("Renaming {} items", pairs.len()),
        }
    }
}

/// How to undo a finished operation.
pub enum Undo {
    Untrash(Vec<gio::File>),
    MoveBack(Vec<(gio::File, gio::File)>),
    /// Moves what the operation made to the Trash.
    Trash(Vec<gio::File>),
    /// Files and the names they had.
    Rename(Vec<(gio::File, String)>),
}

#[derive(Default)]
pub struct Outcome {
    /// What the operation made or put in place, to select.
    pub created: Vec<gio::File>,
    pub undo: Option<Undo>,
    pub errors: Vec<String>,
    /// Files the Trash does not take, such as those on some USB drives.
    pub untrashable: Vec<gio::File>,
    pub cancelled: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Choice {
    Replace,
    Merge,
    KeepBoth,
    Skip,
    Cancel,
}

pub struct Answer {
    pub choice: Choice,
    pub for_all: bool,
}

pub struct Conflict {
    pub name: String,
    /// A folder over a folder: they can merge.
    pub folders: bool,
}

enum Message {
    Progress {
        fraction: Option<f64>,
        detail: String,
    },
    Conflict(Conflict, Sender<Answer>),
    Done(Outcome),
}

/// An operation in progress, as windows show it.
pub struct Task {
    pub title: String,
    pub detail: RefCell<String>,
    pub fraction: Cell<Option<f64>>,
    cancellable: gio::Cancellable,
}

impl Task {
    pub fn cancel(&self) {
        self.cancellable.cancel();
    }
}

/// The operations shown in progress, for every window.
#[derive(Default)]
pub struct Tasks {
    shown: RefCell<Vec<Rc<Task>>>,
    listeners: RefCell<Vec<Box<dyn Fn() -> bool>>>,
}

impl Tasks {
    pub fn shown(&self) -> Vec<Rc<Task>> {
        self.shown.borrow().clone()
    }

    /// Calls `f` when an operation shows or ends, until it returns false.
    pub fn connect_changed(&self, f: impl Fn() -> bool + 'static) {
        self.listeners.borrow_mut().push(Box::new(f));
    }

    fn changed(&self) {
        let listeners = self.listeners.take();
        let mut kept: Vec<_> = listeners.into_iter().filter(|f| f()).collect();
        let mut listeners = self.listeners.borrow_mut();
        kept.append(&mut listeners);
        *listeners = kept;
    }
}

thread_local! {
    static TASKS: Rc<Tasks> = Rc::default();
    static LAST_UNDO: RefCell<Option<Undo>> = const { RefCell::new(None) };
}

pub fn tasks() -> Rc<Tasks> {
    TASKS.with(Rc::clone)
}

pub fn set_undo(undo: Option<Undo>) {
    LAST_UNDO.with_borrow_mut(|last| *last = undo);
}

pub fn take_undo() -> Option<Undo> {
    LAST_UNDO.with_borrow_mut(Option::take)
}

pub fn can_undo() -> bool {
    LAST_UNDO.with_borrow(Option::is_some)
}

/// Runs a job; `ask` settles name conflicts and `done` gets the outcome.
pub fn run(
    job: Job,
    ask: impl AsyncFn(Conflict) -> Answer + 'static,
    done: impl FnOnce(Outcome) + 'static,
) {
    let task = Rc::new(Task {
        title: job.title(),
        detail: RefCell::default(),
        fraction: Cell::new(None),
        cancellable: gio::Cancellable::new(),
    });
    let (sender, receiver) = async_channel::unbounded();
    let cancellable = task.cancellable.clone();
    std::thread::spawn(move || {
        let mut worker = Worker::new(sender, cancellable);
        let outcome = worker.run(job);
        let _ = worker.sender.send_blocking(Message::Done(outcome));
    });

    let finished = Rc::new(Cell::new(false));
    glib::timeout_add_local_once(
        SHOW_AFTER,
        glib::clone!(
            #[strong]
            task,
            #[strong]
            finished,
            move || {
                if !finished.get() {
                    let tasks = tasks();
                    tasks.shown.borrow_mut().push(task);
                    tasks.changed();
                }
            }
        ),
    );
    glib::spawn_future_local(async move {
        let mut done = Some(done);
        while let Ok(message) = receiver.recv().await {
            match message {
                Message::Progress { fraction, detail } => {
                    task.fraction.set(fraction);
                    task.detail.replace(detail);
                }
                Message::Conflict(conflict, reply) => {
                    let _ = reply.send(ask(conflict).await).await;
                }
                Message::Done(outcome) => {
                    finished.set(true);
                    let tasks = tasks();
                    tasks
                        .shown
                        .borrow_mut()
                        .retain(|shown| !Rc::ptr_eq(shown, &task));
                    tasks.changed();
                    if let Some(done) = done.take() {
                        done(outcome);
                    }
                    break;
                }
            }
        }
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Copy,
    Move,
}

struct Worker {
    sender: Sender<Message>,
    cancellable: gio::Cancellable,
    /// Bytes or items to go through, and done so far.
    total: u64,
    done: u64,
    counting_bytes: bool,
    last_report: Instant,
    file_policy: Option<Choice>,
    folder_policy: Option<Choice>,
    errors: Vec<String>,
    /// Set when the outcome cannot be undone exactly, such as after a merge.
    lossy: bool,
}

impl Worker {
    fn new(sender: Sender<Message>, cancellable: gio::Cancellable) -> Self {
        Self {
            sender,
            cancellable,
            total: 0,
            done: 0,
            counting_bytes: false,
            // The first report goes out at once.
            last_report: Instant::now()
                .checked_sub(REPORT_EVERY)
                .unwrap_or_else(Instant::now),
            file_policy: None,
            folder_policy: None,
            errors: Vec::new(),
            lossy: false,
        }
    }

    fn cancelled(&self) -> bool {
        self.cancellable.is_cancelled()
    }

    fn run(&mut self, job: Job) -> Outcome {
        let mut outcome = Outcome::default();
        match job {
            Job::Copy { sources, folder } => {
                let placed = self.transfer(&sources, &folder, Mode::Copy, false);
                outcome.undo = Some(Undo::Trash(
                    placed.iter().map(|(to, _)| to.clone()).collect(),
                ));
                outcome.created = placed.into_iter().map(|(to, _)| to).collect();
            }
            Job::Duplicate(files) => {
                let mut placed = Vec::new();
                for file in &files {
                    if let Some(folder) = file.parent() {
                        placed.extend(self.transfer(
                            std::slice::from_ref(file),
                            &folder,
                            Mode::Copy,
                            true,
                        ));
                    }
                }
                outcome.undo = Some(Undo::Trash(
                    placed.iter().map(|(to, _)| to.clone()).collect(),
                ));
                outcome.created = placed.into_iter().map(|(to, _)| to).collect();
            }
            Job::Move { sources, folder } => {
                let placed = self.transfer(&sources, &folder, Mode::Move, false);
                outcome.created = placed.iter().map(|(to, _)| to.clone()).collect();
                outcome.undo = Some(Undo::MoveBack(placed));
            }
            Job::Trash(files) => {
                let (trashed, untrashable) = self.trash(&files);
                outcome.untrashable = untrashable;
                outcome.undo = Some(Undo::Untrash(trashed));
            }
            Job::Delete(files) => self.delete(&files),
            Job::Restore(items) => {
                let restored = self.restore(&items);
                outcome.undo = Some(Undo::Trash(restored.clone()));
                outcome.created = restored;
            }
            Job::Untrash(files) => outcome.created = self.untrash(&files),
            Job::MoveBack(pairs) => outcome.created = self.move_back(&pairs),
            Job::EmptyTrash => self.empty_trash(),
            Job::Extract { archive, folder } => {
                outcome.created.extend(self.extract(&archive, &folder));
                outcome.undo = Some(Undo::Trash(outcome.created.clone()));
            }
            Job::Compress { files, folder } => {
                outcome.created.extend(self.compress(&files, &folder));
                outcome.undo = Some(Undo::Trash(outcome.created.clone()));
            }
            Job::Rename(pairs) => {
                let renamed = self.rename(&pairs);
                outcome.created = renamed.iter().map(|(file, _)| file.clone()).collect();
                outcome.undo = Some(Undo::Rename(renamed));
            }
        }
        outcome.cancelled = self.cancelled();
        if self.lossy
            || outcome.cancelled
            || matches!(&outcome.undo, Some(Undo::Trash(files) | Undo::Untrash(files)) if files.is_empty())
            || matches!(&outcome.undo, Some(Undo::MoveBack(pairs)) if pairs.is_empty())
            || matches!(&outcome.undo, Some(Undo::Rename(pairs)) if pairs.is_empty())
        {
            outcome.undo = None;
        }
        outcome.errors = std::mem::take(&mut self.errors);
        outcome
    }

    fn report(&mut self, detail: impl FnOnce() -> String) {
        if self.last_report.elapsed() < REPORT_EVERY {
            return;
        }
        self.last_report = Instant::now();
        let fraction = (self.total > 0).then(|| (self.done as f64 / self.total as f64).min(1.0));
        let detail = if self.counting_bytes && self.total > 0 {
            format!(
                "{} of {}",
                glib::format_size(self.done),
                glib::format_size(self.total)
            )
        } else {
            detail()
        };
        let _ = self
            .sender
            .send_blocking(Message::Progress { fraction, detail });
    }

    fn fail(&mut self, verb: &str, file: &gio::File, err: &glib::Error) {
        if !err.matches(gio::IOErrorEnum::Cancelled) {
            self.errors.push(format!(
                "Couldn't {verb} “{}”: {}",
                display(file),
                err.message()
            ));
        }
    }

    /// What to do with a name already taken, asking unless told to do the same for all.
    fn ask(&mut self, name: String, folders: bool) -> Choice {
        let policy = if folders {
            self.folder_policy
        } else {
            self.file_policy
        };
        if let Some(choice) = policy {
            return choice;
        }
        let (reply, answer) = async_channel::bounded(1);
        let asked = self
            .sender
            .send_blocking(Message::Conflict(Conflict { name, folders }, reply));
        let answer = asked
            .ok()
            .and_then(|()| answer.recv_blocking().ok())
            .unwrap_or(Answer {
                choice: Choice::Cancel,
                for_all: false,
            });
        if answer.choice == Choice::Cancel {
            self.cancellable.cancel();
        } else if answer.for_all {
            if folders {
                self.folder_policy = Some(answer.choice);
            } else {
                self.file_policy = Some(answer.choice);
            }
        }
        answer.choice
    }

    /// Copies or moves files into a folder; returns (where each went, where it came from).
    fn transfer(
        &mut self,
        sources: &[gio::File],
        folder: &gio::File,
        mode: Mode,
        duplicate: bool,
    ) -> Vec<(gio::File, gio::File)> {
        if mode == Mode::Copy {
            self.counting_bytes = true;
            self.total += sources
                .iter()
                .map(|source| self.measure(source).0)
                .sum::<u64>();
        }
        let mut placed = Vec::new();
        for source in sources {
            if self.cancelled() {
                break;
            }
            let Some(name) = source.basename() else {
                continue;
            };
            let same_folder = source.parent().is_some_and(|parent| parent.equal(folder));
            if mode == Mode::Move && same_folder {
                continue;
            }
            if folder.equal(source) || folder.has_prefix(source) {
                self.errors
                    .push(format!("Couldn't put “{}” inside itself", display(source)));
                continue;
            }
            let target = if duplicate || (mode == Mode::Copy && same_folder) {
                unique(folder, &name.to_string_lossy(), is_dir(source), " copy")
            } else {
                folder.child(&name)
            };
            if let Some(target) = self.place(source, target, mode) {
                placed.push((target, source.clone()));
            }
        }
        placed
    }

    /// Puts one file at `target`, settling a taken name first. Returns where it went.
    fn place(&mut self, source: &gio::File, target: gio::File, mode: Mode) -> Option<gio::File> {
        let mut target = target;
        let mut overwrite = false;
        if exists(&target) {
            let folders = is_dir(source) && is_dir(&target);
            let name = display(&target);
            match self.ask(name.clone(), folders) {
                Choice::Skip | Choice::Cancel => {
                    self.skip(source);
                    return None;
                }
                Choice::KeepBoth => {
                    let folder = target.parent()?;
                    let name = target.basename()?.to_string_lossy().into_owned();
                    target = unique(&folder, &name, is_dir(source), "");
                }
                Choice::Merge if folders => {
                    self.lossy = true;
                    self.merge(source, &target, mode);
                    return Some(target);
                }
                Choice::Replace | Choice::Merge => {
                    // Clearing the place would delete what is to go there.
                    if source.has_prefix(&target) {
                        self.errors.push(format!(
                            "Couldn't replace “{name}”: the item to put there is inside it"
                        ));
                        return None;
                    }
                    self.lossy = true;
                    if is_dir(&target) || is_dir(source) {
                        if !self.delete_tree(&target) {
                            return None;
                        }
                    } else {
                        overwrite = true;
                    }
                }
            }
        }
        let flags = if overwrite {
            gio::FileCopyFlags::OVERWRITE
        } else {
            gio::FileCopyFlags::NONE
        };
        if mode == Mode::Move {
            let moved = source.move_(
                &target,
                flags
                    | gio::FileCopyFlags::NOFOLLOW_SYMLINKS
                    | gio::FileCopyFlags::NO_FALLBACK_FOR_MOVE,
                Some(&self.cancellable),
                None,
            );
            match moved {
                Ok(()) => return Some(target),
                // Another drive: copy, then remove the original.
                Err(err)
                    if err.matches(gio::IOErrorEnum::NotSupported)
                        || err.matches(gio::IOErrorEnum::WouldRecurse) =>
                {
                    self.counting_bytes = true;
                    self.total += self.measure(source).0;
                    if self.copy_tree(source, &target, flags) {
                        self.delete_tree(source);
                        return Some(target);
                    }
                    return None;
                }
                Err(err) => {
                    self.fail("move", source, &err);
                    return None;
                }
            }
        }
        self.copy_tree(source, &target, flags).then_some(target)
    }

    fn skip(&mut self, source: &gio::File) {
        if self.counting_bytes {
            self.done += self.measure(source).0;
        }
    }

    /// Puts a folder's items into a folder already there.
    fn merge(&mut self, source: &gio::File, target: &gio::File, mode: Mode) {
        for child in self.children(source) {
            if self.cancelled() {
                return;
            }
            if let Some(name) = child.basename() {
                self.place(&child, target.child(name), mode);
            }
        }
        if mode == Mode::Move {
            // Only goes if everything moved out.
            let _ = source.delete(Some(&self.cancellable));
        }
    }

    /// Copies a file or a whole folder; true if all of it copied.
    fn copy_tree(
        &mut self,
        source: &gio::File,
        target: &gio::File,
        flags: gio::FileCopyFlags,
    ) -> bool {
        if self.cancelled() {
            return false;
        }
        if is_dir(source) {
            if let Err(err) = target.make_directory(Some(&self.cancellable)) {
                self.fail("copy", source, &err);
                return false;
            }
            let mut complete = true;
            for child in self.children(source) {
                if let Some(name) = child.basename() {
                    complete &=
                        self.copy_tree(&child, &target.child(name), gio::FileCopyFlags::NONE);
                }
            }
            // The folder's dates and permissions, once its items are in.
            let _ = source.copy_attributes(
                target,
                gio::FileCopyFlags::NOFOLLOW_SYMLINKS | gio::FileCopyFlags::ALL_METADATA,
                Some(&self.cancellable),
            );
            return complete && !self.cancelled();
        }
        let base = self.done;
        let size = self.measure(source).0;
        let cancellable = self.cancellable.clone();
        let mut progress = |current: i64, _total: i64| {
            self.done = base + current.max(0) as u64;
            self.report(String::new);
        };
        let copied = source.copy(
            target,
            flags | gio::FileCopyFlags::NOFOLLOW_SYMLINKS | gio::FileCopyFlags::ALL_METADATA,
            Some(&cancellable),
            Some(&mut progress),
        );
        self.done = base + size;
        match copied {
            Ok(()) => true,
            Err(err) => {
                self.fail("copy", source, &err);
                false
            }
        }
    }

    /// Deletes a file or a whole folder; true if all of it went.
    fn delete_tree(&mut self, file: &gio::File) -> bool {
        if self.cancelled() {
            return false;
        }
        if is_dir(file) {
            for child in self.children(file) {
                self.delete_tree(&child);
            }
        }
        if !self.counting_bytes {
            self.done += 1;
            let done = self.done;
            let total = self.total;
            self.report(|| format!("{done} of {total} items"));
        }
        match file.delete(Some(&self.cancellable)) {
            Ok(()) => true,
            Err(err) => {
                self.fail("delete", file, &err);
                false
            }
        }
    }

    fn delete(&mut self, files: &[gio::File]) {
        self.total = files.iter().map(|file| self.measure(file).1).sum();
        for file in files {
            self.delete_tree(file);
        }
    }

    /// Moves files to the Trash; returns those moved and those it does not take.
    fn trash(&mut self, files: &[gio::File]) -> (Vec<gio::File>, Vec<gio::File>) {
        let (mut trashed, mut untrashable) = (Vec::new(), Vec::new());
        self.total = files.len() as u64;
        for file in files {
            if self.cancelled() {
                break;
            }
            match file.trash(Some(&self.cancellable)) {
                Ok(()) => trashed.push(file.clone()),
                Err(err) if err.matches(gio::IOErrorEnum::NotSupported) => {
                    untrashable.push(file.clone());
                }
                Err(err) => self.fail("move to the Trash", file, &err),
            }
            self.done += 1;
            let (done, total) = (self.done, self.total);
            self.report(|| format!("{done} of {total} items"));
        }
        (trashed, untrashable)
    }

    /// Moves items out of the Trash to where they were; returns where they went.
    fn restore(&mut self, items: &[gio::File]) -> Vec<gio::File> {
        let mut restored = Vec::new();
        self.total = items.len() as u64;
        for item in items {
            if self.cancelled() {
                break;
            }
            let original = item
                .query_info(
                    "trash::orig-path",
                    gio::FileQueryInfoFlags::NONE,
                    Some(&self.cancellable),
                )
                .ok()
                .and_then(|info| info.attribute_byte_string("trash::orig-path"))
                .map(|path| gio::File::for_path(path.as_str()));
            match original {
                Some(original) => restored.extend(self.put_back(item, &original)),
                None => self.errors.push(format!(
                    "Couldn't restore “{}”: where it came from is unknown",
                    display(item)
                )),
            }
            self.done += 1;
        }
        restored
    }

    /// Moves a file back to a place it was, keeping both if the name is taken since.
    fn put_back(&mut self, file: &gio::File, to: &gio::File) -> Option<gio::File> {
        let folder = to.parent()?;
        let _ = folder.make_directory_with_parents(Some(&self.cancellable));
        let mut to = to.clone();
        if exists(&to) {
            let name = to.basename()?.to_string_lossy().into_owned();
            to = unique(&folder, &name, is_dir(file), "");
        }
        match file.move_(
            &to,
            gio::FileCopyFlags::NOFOLLOW_SYMLINKS,
            Some(&self.cancellable),
            None,
        ) {
            Ok(()) => Some(to),
            Err(err) => {
                self.fail("move back", file, &err);
                None
            }
        }
    }

    /// Finds files just moved to the Trash by where they were, and puts them back.
    fn untrash(&mut self, files: &[gio::File]) -> Vec<gio::File> {
        let trash = crate::places::trash();
        let mut items: Vec<(String, String, gio::File)> = Vec::new();
        if let Ok(children) = trash.enumerate_children(
            "standard::name,trash::orig-path,trash::deletion-date",
            gio::FileQueryInfoFlags::NONE,
            Some(&self.cancellable),
        ) {
            for info in children.flatten() {
                if let Some(original) = info.attribute_byte_string("trash::orig-path") {
                    let date = info
                        .attribute_string("trash::deletion-date")
                        .map(Into::into)
                        .unwrap_or_default();
                    items.push((original.into(), date, trash.child(info.name())));
                }
            }
        }
        let mut restored = Vec::new();
        for file in files {
            let Some(path) = file.path() else {
                continue;
            };
            let path = path.to_string_lossy();
            // The latest of several with the same original place.
            let item = items
                .iter()
                .filter(|(original, _, _)| *original == path)
                .max_by(|a, b| a.1.cmp(&b.1))
                .map(|(_, _, item)| item.clone());
            match item {
                Some(item) => restored.extend(self.put_back(&item, file)),
                None => self
                    .errors
                    .push(format!("Couldn't find “{}” in the Trash", display(file))),
            }
        }
        restored
    }

    fn move_back(&mut self, pairs: &[(gio::File, gio::File)]) -> Vec<gio::File> {
        pairs
            .iter()
            .filter_map(|(now, before)| self.put_back(now, before))
            .collect()
    }

    fn empty_trash(&mut self) {
        let items = self.children(&crate::places::trash());
        self.total = items.len() as u64;
        for item in items {
            if self.cancelled() {
                break;
            }
            if let Err(err) = item.delete(Some(&self.cancellable)) {
                self.fail("delete", &item, &err);
            }
            self.done += 1;
            let (done, total) = (self.done, self.total);
            self.report(|| format!("{done} of {total} items"));
        }
    }

    /// Extracts an archive next to it: a single item comes out as it is, several land in
    /// a folder named after the archive.
    fn extract(&mut self, archive: &gio::File, folder: &gio::File) -> Option<gio::File> {
        let (Some(path), Some(name)) = (archive.path(), archive.basename()) else {
            return None;
        };
        let name = name.to_string_lossy().into_owned();
        let stem = split_name(&name).0.to_owned();
        let scratch = unique(folder, &format!(".{stem}.extracting"), true, "");
        if let Err(err) = scratch.make_directory(Some(&self.cancellable)) {
            self.fail("extract", archive, &err);
            return None;
        }
        let scratch_path = scratch.path()?;
        let mut command = Command::new("bsdtar");
        command.arg("-xf").arg(&path).arg("-C").arg(&scratch_path);
        if let Err(err) = self.command(command) {
            if !self.cancelled() {
                self.errors
                    .push(format!("Couldn't extract “{name}”: {err}"));
            }
            // Removed even when cancelled.
            let _ = std::fs::remove_dir_all(&scratch_path);
            return None;
        }
        let items = self.children(&scratch);
        let result = match items.as_slice() {
            [only] => {
                let only_name = only.basename()?.to_string_lossy().into_owned();
                let target = unique(folder, &only_name, is_dir(only), "");
                only.move_(
                    &target,
                    gio::FileCopyFlags::NOFOLLOW_SYMLINKS,
                    gio::Cancellable::NONE,
                    None,
                )
                .map(|()| target)
            }
            _ => {
                let target = unique(folder, &stem, true, "");
                scratch
                    .move_(
                        &target,
                        gio::FileCopyFlags::NOFOLLOW_SYMLINKS,
                        gio::Cancellable::NONE,
                        None,
                    )
                    .map(|()| target)
            }
        };
        if scratch_path.exists() {
            let _ = std::fs::remove_dir_all(&scratch_path);
        }
        match result {
            Ok(target) => Some(target),
            Err(err) => {
                self.fail("extract", archive, &err);
                None
            }
        }
    }

    /// Renames files; returns each renamed file with the name it had. Each takes a passing
    /// name first, so names traded among the files do not clash.
    fn rename(&mut self, pairs: &[(gio::File, String)]) -> Vec<(gio::File, String)> {
        self.total = pairs.len() as u64;
        let mut passing = Vec::new();
        for (i, (file, name)) in pairs.iter().enumerate() {
            if self.cancelled() {
                break;
            }
            let before = display(file);
            match file.set_display_name(
                &format!(".nest-renaming-{}-{i}", std::process::id()),
                Some(&self.cancellable),
            ) {
                Ok(moved) => passing.push((moved, before, name.clone())),
                Err(err) => self.fail("rename", file, &err),
            }
        }
        let mut renamed = Vec::new();
        for (moved, before, name) in passing {
            match moved.set_display_name(&name, gio::Cancellable::NONE) {
                Ok(file) => renamed.push((file, before)),
                Err(err) => {
                    self.errors
                        .push(format!("Couldn't rename “{before}”: {}", err.message()));
                    let _ = moved.set_display_name(&before, gio::Cancellable::NONE);
                }
            }
            self.done += 1;
            let (done, total) = (self.done, self.total);
            self.report(|| format!("{done} of {total} items"));
        }
        renamed
    }

    /// Compresses files into a ZIP archive in `folder`.
    fn compress(&mut self, files: &[gio::File], folder: &gio::File) -> Option<gio::File> {
        let name = match files {
            [file] => format!("{}.zip", file.basename()?.to_string_lossy()),
            _ => "Archive.zip".into(),
        };
        let target = unique(folder, &name, false, "");
        let path = target.path()?;
        let mut command = Command::new("bsdtar");
        // Names go in as "./name", which the archive then drops: bsdtar would take a name
        // starting with "-" for an option and one starting with "@" for an archive.
        command
            .arg("-a")
            .arg("-cf")
            .arg(&path)
            .arg("-s")
            .arg("|^\\./||");
        for file in files {
            let (Some(parent), Some(name)) =
                (file.parent().and_then(|p| p.path()), file.basename())
            else {
                continue;
            };
            command.arg("-C").arg(parent).arg(Path::new(".").join(name));
        }
        match self.command(command) {
            Ok(()) => Some(target),
            Err(err) => {
                if !self.cancelled() {
                    self.errors.push(format!(
                        "Couldn't compress {}: {err}",
                        crate::files::describe(files)
                    ));
                }
                let _ = std::fs::remove_file(path);
                None
            }
        }
    }

    /// Runs a command to its end, or stops it when cancelled.
    fn command(&mut self, mut command: Command) -> Result<(), String> {
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|err| err.to_string())?;
        // Read as it comes: a command with much to say would wait on a full pipe forever.
        let stderr = child.stderr.take();
        let said = std::thread::spawn(move || {
            let mut said = String::new();
            if let Some(mut stderr) = stderr {
                let _ = stderr.read_to_string(&mut said);
            }
            said
        });
        loop {
            if self.cancelled() {
                let _ = child.kill();
                let _ = child.wait();
                return Err("Cancelled".into());
            }
            match child.try_wait() {
                Ok(Some(status)) if status.success() => return Ok(()),
                Ok(Some(_)) => {
                    let said = said.join().unwrap_or_default();
                    let message = said
                        .lines()
                        .find(|line| !line.trim().is_empty())
                        .unwrap_or("it may be damaged")
                        .trim_start_matches("bsdtar: ")
                        .to_owned();
                    return Err(message);
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(50)),
                Err(err) => return Err(err.to_string()),
            }
        }
    }

    fn children(&self, folder: &gio::File) -> Vec<gio::File> {
        let Ok(children) = folder.enumerate_children(
            "standard::name",
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            Some(&self.cancellable),
        ) else {
            return Vec::new();
        };
        children
            .flatten()
            .map(|info| folder.child(info.name()))
            .collect()
    }

    /// The bytes and items in a file or folder.
    fn measure(&self, file: &gio::File) -> (u64, u64) {
        let Ok(info) = file.query_info(
            "standard::type,standard::size",
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            Some(&self.cancellable),
        ) else {
            return (0, 1);
        };
        if info.file_type() != gio::FileType::Directory {
            return (info.size().max(0) as u64, 1);
        }
        self.children(file)
            .iter()
            .map(|child| self.measure(child))
            .fold((0, 1), |(bytes, items), (b, i)| (bytes + b, items + i))
    }
}

fn exists(file: &gio::File) -> bool {
    file.query_info(
        "standard::type",
        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
        gio::Cancellable::NONE,
    )
    .is_ok()
}

fn is_dir(file: &gio::File) -> bool {
    file.query_file_type(
        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
        gio::Cancellable::NONE,
    ) == gio::FileType::Directory
}

fn display(file: &gio::File) -> String {
    crate::places::name(file)
}

/// A free name in `folder` like `name`: "photo copy.jpg", "photo copy 2.jpg" with the
/// " copy" mark, or "photo 2.jpg" without.
pub fn unique(folder: &gio::File, name: &str, dir: bool, mark: &str) -> gio::File {
    let (stem, extension) = if dir { (name, "") } else { split_name(name) };
    let candidate = |n: u32| {
        let number = if n > 1 {
            format!(" {n}")
        } else {
            String::new()
        };
        folder.child(format!("{stem}{mark}{number}{extension}"))
    };
    (1..)
        .map(candidate)
        .find(|file| !exists(file))
        .unwrap_or_else(|| folder.child(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacing_a_folder_keeps_the_item_inside_it() {
        let top = std::env::temp_dir().join(format!("nest-test-{}", std::process::id()));
        let inner = top.join("A").join("A");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::write(inner.join("note.txt"), "kept").unwrap();

        let (sender, _receiver) = async_channel::unbounded();
        let mut worker = Worker::new(sender, gio::Cancellable::new());
        worker.folder_policy = Some(Choice::Replace);
        let outcome = worker.run(Job::Copy {
            sources: vec![gio::File::for_path(&inner)],
            folder: gio::File::for_path(&top),
        });

        assert_eq!(outcome.errors.len(), 1);
        assert_eq!(
            std::fs::read_to_string(inner.join("note.txt")).unwrap(),
            "kept"
        );
        std::fs::remove_dir_all(top).unwrap();
    }
}
