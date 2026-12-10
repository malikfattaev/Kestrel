//! Renaming many items at once: replacing text in their names, or giving them one name
//! with a number each. The new names show as they are typed, with what stands in the way.

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::files::split_name;

/// An item to rename: its file, its name now and whether it is a folder.
pub struct Item {
    pub file: gio::File,
    pub name: String,
    pub is_folder: bool,
}

/// How many new names the preview lists.
const PREVIEWED: usize = 100;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Replace,
    Number,
}

/// Asks how to rename the items; gives the items whose names change, with their new names.
pub async fn many(
    parent: &impl IsA<gtk::Widget>,
    items: Vec<Item>,
) -> Option<Vec<(gio::File, String)>> {
    let items = Rc::new(items);
    let first_stem = items
        .first()
        .map(|item| stem(item).to_owned())
        .unwrap_or_default();

    let replace_mode = gtk::ToggleButton::builder()
        .label("Find and Replace")
        .active(true)
        .hexpand(true)
        .build();
    let number_mode = gtk::ToggleButton::builder()
        .label("Name and Number")
        .group(&replace_mode)
        .hexpand(true)
        .build();
    let modes = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    modes.add_css_class("linked");
    modes.append(&replace_mode);
    modes.append(&number_mode);

    let find = adw::EntryRow::builder().title("Find").build();
    let replacement = adw::EntryRow::builder().title("Replace With").build();
    let replace_group = adw::PreferencesGroup::new();
    replace_group.add(&find);
    replace_group.add(&replacement);

    let name = adw::EntryRow::builder()
        .title("Name")
        .text(&first_stem)
        .build();
    let start = adw::SpinRow::with_range(0.0, 1_000_000.0, 1.0);
    start.set_title("Start Numbers At");
    start.set_value(1.0);
    let number_group = adw::PreferencesGroup::new();
    number_group.add(&name);
    number_group.add(&start);

    let settings = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .vhomogeneous(false)
        .build();
    settings.add_named(&replace_group, Some("replace"));
    settings.add_named(&number_group, Some("number"));

    let preview = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .build();
    preview.add_css_class("boxed-list");
    let preview_scroller = gtk::ScrolledWindow::builder()
        .child(&preview)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(260)
        .build();
    let problem = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .visible(false)
        .build();
    problem.add_css_class("error");

    let cancel = gtk::Button::with_label("Cancel");
    let rename = gtk::Button::with_label("Rename");
    rename.add_css_class("suggested-action");
    let header = adw::HeaderBar::builder()
        .show_start_title_buttons(false)
        .show_end_title_buttons(false)
        .build();
    header.pack_start(&cancel);
    header.pack_end(&rename);

    let preview_title = gtk::Label::builder().label("Preview").xalign(0.0).build();
    preview_title.add_css_class("heading");
    let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
    content.set_margin_top(6);
    content.set_margin_bottom(18);
    content.set_margin_start(18);
    content.set_margin_end(18);
    content.append(&modes);
    content.append(&settings);
    content.append(&preview_title);
    content.append(&preview_scroller);
    content.append(&problem);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.set_content(Some(&content));
    let dialog = adw::Dialog::builder()
        .title(format!("Rename {} Items", items.len()))
        .content_width(480)
        .child(&view)
        .default_widget(&rename)
        .build();

    let mode = Rc::new(Cell::new(Mode::Replace));
    // The new names, worked out again with every change.
    let names = {
        let (mode, find, replacement, name, start, items) = (
            Rc::clone(&mode),
            find.clone(),
            replacement.clone(),
            name.clone(),
            start.clone(),
            Rc::clone(&items),
        );
        Rc::new(move || -> Vec<String> {
            let first = start.value() as u64;
            items
                .iter()
                .enumerate()
                .map(|(i, item)| match mode.get() {
                    Mode::Replace if find.text().is_empty() => item.name.clone(),
                    Mode::Replace => item.name.replace(find.text().as_str(), &replacement.text()),
                    Mode::Number => {
                        let extension = if item.is_folder {
                            ""
                        } else {
                            split_name(&item.name).1
                        };
                        let number = first + i as u64;
                        match name.text().trim() {
                            "" => format!("{number}{extension}"),
                            name => format!("{name} {number}{extension}"),
                        }
                    }
                })
                .collect()
        })
    };
    let update = {
        let (names, items, preview, problem, rename) = (
            Rc::clone(&names),
            Rc::clone(&items),
            preview.clone(),
            problem.clone(),
            rename.clone(),
        );
        Rc::new(move || {
            let names = names();
            preview.remove_all();
            for (item, new) in items.iter().zip(&names).take(PREVIEWED) {
                preview.append(&preview_row(&item.name, new));
            }
            if items.len() > PREVIEWED {
                let more = adw::ActionRow::builder()
                    .title(format!("and {} more", items.len() - PREVIEWED))
                    .build();
                more.add_css_class("dim-label");
                preview.append(&more);
            }
            let trouble = trouble(&items, &names);
            problem.set_visible(trouble.is_some());
            problem.set_text(trouble.as_deref().unwrap_or_default());
            let changes = items
                .iter()
                .zip(&names)
                .any(|(item, new)| item.name != *new);
            rename.set_sensitive(trouble.is_none() && changes);
        })
    };
    update();

    let switch = {
        let (mode, settings, update, find, name) = (
            Rc::clone(&mode),
            settings.clone(),
            Rc::clone(&update),
            find.clone(),
            name.clone(),
        );
        move |to: Mode| {
            mode.set(to);
            settings.set_visible_child_name(match to {
                Mode::Replace => "replace",
                Mode::Number => "number",
            });
            update();
            match to {
                Mode::Replace => find.grab_focus(),
                Mode::Number => name.grab_focus(),
            };
        }
    };
    let switch = Rc::new(switch);
    for (button, to) in [(&replace_mode, Mode::Replace), (&number_mode, Mode::Number)] {
        let switch = Rc::clone(&switch);
        button.connect_toggled(move |button| {
            if button.is_active() {
                switch(to);
            }
        });
    }
    for entry in [&find, &replacement, &name] {
        let update = Rc::clone(&update);
        entry.connect_changed(move |_| update());
    }
    {
        let update = Rc::clone(&update);
        start.connect_value_notify(move |_| update());
    }
    // Enter in a field renames, when it can.
    for entry in [&find, &replacement, &name] {
        let rename = rename.clone();
        entry.connect_entry_activated(move |_| {
            if rename.is_sensitive() {
                rename.emit_clicked();
            }
        });
    }

    let (sender, receiver) = async_channel::bounded::<bool>(1);
    {
        let (sender, dialog) = (sender.clone(), dialog.clone());
        cancel.connect_clicked(move |_| {
            let _ = sender.try_send(false);
            dialog.close();
        });
    }
    {
        let (sender, dialog) = (sender.clone(), dialog.clone());
        rename.connect_clicked(move |_| {
            let _ = sender.try_send(true);
            dialog.close();
        });
    }
    dialog.connect_closed(move |_| {
        let _ = sender.try_send(false);
    });
    find.connect_map(|find| {
        find.grab_focus();
    });
    dialog.present(Some(parent));

    if !receiver.recv().await.unwrap_or(false) {
        return None;
    }
    let names = names();
    Some(
        items
            .iter()
            .zip(names)
            .filter(|(item, new)| item.name != *new)
            .map(|(item, new)| (item.file.clone(), new))
            .collect(),
    )
}

fn stem(item: &Item) -> &str {
    if item.is_folder {
        &item.name
    } else {
        split_name(&item.name).0
    }
}

fn preview_row(old: &str, new: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(glib::markup_escape_text(new))
        .build();
    if old != new {
        row.set_subtitle(&glib::markup_escape_text(old));
    } else {
        row.add_css_class("dim-label");
    }
    row
}

/// What keeps the items from taking the new names, if anything.
fn trouble(items: &[Item], names: &[String]) -> Option<String> {
    let renamed: HashSet<String> = items.iter().map(|item| item.file.uri().into()).collect();
    let mut taken = HashSet::new();
    for (item, name) in items.iter().zip(names) {
        if name.trim().is_empty() {
            return Some("Every item needs a name.".into());
        }
        if name.contains('/') {
            return Some("Names can't contain “/”.".into());
        }
        if name == "." || name == ".." {
            return Some(format!("“{name}” isn't a valid name."));
        }
        let Some(folder) = item.file.parent() else {
            continue;
        };
        let target = folder.child(name);
        if !taken.insert(String::from(target.uri())) {
            return Some(format!("More than one item would be named “{name}”."));
        }
        // Taken by an item that is not being renamed itself.
        if name != &item.name
            && !renamed.contains(target.uri().as_str())
            && target.query_exists(gio::Cancellable::NONE)
        {
            return Some(format!("“{name}” is already taken."));
        }
    }
    None
}
