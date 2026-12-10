//! Properties: what an item is, how big, where, when it changed and which app opens it.
//! A folder's size is counted in the background.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::files;

pub fn show(parent: &impl IsA<gtk::Widget>, infos: &[gio::FileInfo]) {
    let Some(first) = infos.first() else {
        return;
    };
    let single = infos.len() == 1;
    let title = if single {
        first.display_name().to_string()
    } else {
        format!("{} items", infos.len())
    };

    let icon = gtk::Image::builder().pixel_size(64).build();
    match (single, first.icon()) {
        (true, Some(gicon)) => icon.set_from_gicon(&gicon),
        _ => icon.set_icon_name(Some("edit-copy-symbolic")),
    }
    let name = gtk::Label::builder()
        .label(&title)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .justify(gtk::Justification::Center)
        .build();
    name.add_css_class("title-3");

    let group = adw::PreferencesGroup::new();
    let row = |title: &str, value: &str| {
        let row = adw::ActionRow::builder()
            .title(title)
            .subtitle(value)
            .build();
        row.add_css_class("property");
        group.add(&row);
        row
    };
    if single {
        row("Kind", &files::kind(first));
    }
    let size = row("Size", "Counting…");
    let file_list: Vec<gio::File> = infos.iter().filter_map(files::file).collect();
    if let Some(folder) = file_list.first().and_then(|file| file.parent()) {
        let place = folder.path().map_or_else(
            || folder.uri().to_string(),
            |path| path.display().to_string(),
        );
        // The one detail worth copying.
        row("Location", &place).set_subtitle_selectable(true);
    }
    if single {
        if let Some(time) = first.modification_date_time() {
            row("Modified", &files::date(&time));
        }
        let created = first.attribute_uint64("time::created");
        if created > 0
            && let Ok(time) = glib::DateTime::from_unix_local(created as i64)
        {
            row("Created", &files::date(&time));
        }
    }

    let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
    content.set_margin_top(12);
    content.set_margin_bottom(24);
    content.set_margin_start(24);
    content.set_margin_end(24);
    content.append(&icon);
    content.append(&name);
    content.append(&group);
    if single
        && !files::is_folder(first)
        && let Some(opens_with) = opens_with(first)
    {
        content.append(&opens_with);
    }
    let toasts = adw::ToastOverlay::new();
    if single
        && !first.is_symlink()
        && let Some(file) = files::file(first).filter(|file| file.path().is_some())
    {
        let permissions = adw::PreferencesGroup::builder()
            .title("Permissions")
            .visible(false)
            .build();
        content.append(&permissions);
        show_permissions(file, files::is_folder(first), permissions, toasts.clone());
    }

    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    // A small window shows the rest by scrolling.
    let scroller = gtk::ScrolledWindow::builder()
        .child(&content)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .build();
    toasts.set_child(Some(&scroller));
    view.set_content(Some(&toasts));
    let dialog = adw::Dialog::builder()
        .title("Properties")
        .content_width(380)
        .child(&view)
        .build();

    let cancellable = gio::Cancellable::new();
    count(file_list, &cancellable, size);
    dialog.connect_closed(move |_| cancellable.cancel());
    dialog.present(Some(parent));
}

/// Counts the bytes and items of files and folders off the main thread.
fn count(files: Vec<gio::File>, cancellable: &gio::Cancellable, row: adw::ActionRow) {
    let cancellable = cancellable.clone();
    let (sender, receiver) = async_channel::bounded::<(u64, u64, bool)>(4);
    std::thread::spawn(move || {
        let mut totals = (0, 0);
        let mut last = std::time::Instant::now();
        for file in &files {
            measure(file, &cancellable, &mut totals, &mut |totals| {
                if last.elapsed().as_millis() > 150 {
                    last = std::time::Instant::now();
                    let _ = sender.send_blocking((totals.0, totals.1, false));
                }
            });
        }
        if !cancellable.is_cancelled() {
            let _ = sender.send_blocking((totals.0, totals.1, true));
        }
    });
    glib::spawn_future_local(async move {
        while let Ok((bytes, items, done)) = receiver.recv().await {
            let text = if items > 1 {
                format!("{} ({items} items)", glib::format_size(bytes))
            } else {
                glib::format_size(bytes).to_string()
            };
            row.set_subtitle(&if done { text } else { format!("{text}…") });
        }
    });
}

fn measure(
    file: &gio::File,
    cancellable: &gio::Cancellable,
    totals: &mut (u64, u64),
    progress: &mut impl FnMut(&(u64, u64)),
) {
    if cancellable.is_cancelled() {
        return;
    }
    let Ok(info) = file.query_info(
        "standard::type,standard::size,standard::name",
        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
        Some(cancellable),
    ) else {
        return;
    };
    if info.file_type() == gio::FileType::Directory {
        if let Ok(children) = file.enumerate_children(
            "standard::name",
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            Some(cancellable),
        ) {
            for child in children.flatten() {
                totals.1 += 1;
                measure(&file.child(child.name()), cancellable, totals, progress);
            }
        }
    } else {
        totals.0 += info.size().max(0) as u64;
    }
    progress(totals);
}

/// Who may read and change the item, editable by its owner.
fn show_permissions(
    file: gio::File,
    is_folder: bool,
    group: adw::PreferencesGroup,
    toasts: adw::ToastOverlay,
) {
    glib::spawn_future_local(async move {
        let Ok(info) = file
            .query_info_future(
                "unix::mode,owner::user,owner::group",
                gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                glib::Priority::DEFAULT,
            )
            .await
        else {
            return;
        };
        if !info.has_attribute("unix::mode") {
            return;
        }
        let mode = Rc::new(Cell::new(info.attribute_uint32("unix::mode")));
        let user = info.attribute_string("owner::user").unwrap_or_default();
        let owned = user.as_str() == glib::user_name().to_string_lossy();
        // Writes the mode, or puts the switches back as they were.
        let apply = {
            let mode = Rc::clone(&mode);
            let file = file.clone();
            move |new: u32| -> bool {
                let set = file.set_attribute_uint32(
                    "unix::mode",
                    new,
                    gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                    gio::Cancellable::NONE,
                );
                match set {
                    Ok(()) => {
                        mode.set(new);
                        true
                    }
                    Err(err) => {
                        toasts.add_toast(adw::Toast::new(&format!(
                            "Couldn't change the permissions: {}",
                            err.message()
                        )));
                        false
                    }
                }
            }
        };
        let apply = Rc::new(apply);
        let levels = ["None", "Read Only", "Read & Write"];
        let classes = [
            (format!("Owner ({user})"), 6),
            (
                format!(
                    "Group ({})",
                    info.attribute_string("owner::group").unwrap_or_default()
                ),
                3,
            ),
            ("Others".to_owned(), 0),
        ];
        for (title, shift) in classes {
            let row = adw::ComboRow::builder()
                .title(title)
                .model(&gtk::StringList::new(&levels))
                .selected(level(mode.get(), shift))
                .sensitive(owned)
                .build();
            let mode = Rc::clone(&mode);
            let apply = Rc::clone(&apply);
            row.connect_selected_notify(move |row| {
                let current = mode.get();
                if row.selected() == level(current, shift) {
                    return;
                }
                if !apply(with_level(current, shift, row.selected(), is_folder)) {
                    row.set_selected(level(mode.get(), shift));
                }
            });
            group.add(&row);
        }
        if !is_folder {
            let row = adw::SwitchRow::builder()
                .title("Run as a Program")
                .active(mode.get() & 0o100 != 0)
                .sensitive(owned)
                .build();
            let mode = Rc::clone(&mode);
            row.connect_active_notify(move |row| {
                let current = mode.get();
                if row.is_active() == (current & 0o100 != 0) {
                    return;
                }
                // Everyone who may read it may run it.
                let readers = (current & 0o444) >> 2;
                let new = if row.is_active() {
                    current | readers
                } else {
                    current & !0o111
                };
                if !apply(new) {
                    row.set_active(mode.get() & 0o100 != 0);
                }
            });
            group.add(&row);
        }
        if !owned {
            group.set_description(Some("Only the owner can change these."));
        }
        group.set_visible(true);
    });
}

/// How far one class (owner, group or others, by `shift`) may go: none, read or write.
fn level(mode: u32, shift: u32) -> u32 {
    let bits = (mode >> shift) & 0o7;
    match (bits & 0o4 != 0, bits & 0o2 != 0) {
        (true, true) => 2,
        (true, false) => 1,
        _ => 0,
    }
}

/// The mode with one class set to a level. Folders open with the right to read them; a
/// file keeps whether it runs.
fn with_level(mode: u32, shift: u32, level: u32, is_folder: bool) -> u32 {
    let runs = mode & (0o1 << shift);
    let bits = match (level, is_folder) {
        (0, _) => 0,
        (1, true) => 0o5,
        (_, true) => 0o7,
        (1, false) => 0o4 | (runs >> shift),
        (_, false) => 0o6 | (runs >> shift),
    };
    (mode & !(0o7 << shift)) | (bits << shift)
}

/// Picks the app that opens files of this kind.
fn opens_with(info: &gio::FileInfo) -> Option<adw::PreferencesGroup> {
    let content_type = files::content_type(info)?;
    let apps = gio::AppInfo::all_for_type(&content_type);
    if apps.is_empty() {
        return None;
    }
    let names: Vec<String> = apps
        .iter()
        .map(|app| app.display_name().to_string())
        .collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let default = gio::AppInfo::default_for_type(&content_type, false);
    let selected = default
        .and_then(|default| apps.iter().position(|app| app.equal(&default)))
        .unwrap_or(0);
    let row = adw::ComboRow::builder()
        .title("Opens With")
        .subtitle("For every file of this kind")
        .model(&gtk::StringList::new(&names))
        .selected(selected as u32)
        .build();
    let ready = Rc::new(Cell::new(false));
    row.connect_selected_notify(glib::clone!(
        #[strong]
        ready,
        move |row| {
            if !ready.get() {
                return;
            }
            if let Some(app) = apps.get(row.selected() as usize)
                && let Err(err) = app.set_as_default_for_type(&content_type)
            {
                eprintln!("kestrel-nest: cannot set the default app: {err}");
            }
        }
    ));
    ready.set(true);
    let group = adw::PreferencesGroup::new();
    group.add(&row);
    Some(group)
}

#[cfg(test)]
mod tests {
    use super::{level, with_level};

    #[test]
    fn reads_and_sets_levels() {
        assert_eq!(level(0o100644, 6), 2);
        assert_eq!(level(0o100644, 3), 1);
        assert_eq!(level(0o100640, 0), 0);
        assert_eq!(with_level(0o100644, 3, 0, false), 0o100604);
        assert_eq!(with_level(0o100755, 0, 2, false), 0o100757);
        assert_eq!(with_level(0o40755, 3, 2, true), 0o40775);
        assert_eq!(with_level(0o40700, 0, 1, true), 0o40705);
    }
}
