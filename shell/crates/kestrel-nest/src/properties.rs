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

    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(&content));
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
