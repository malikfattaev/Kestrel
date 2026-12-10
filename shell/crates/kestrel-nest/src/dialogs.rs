//! The questions Nest asks: what to do with a name already taken, whether to go ahead
//! with something that cannot be undone, and what to name a file; and why a file cannot
//! be opened.

use adw::prelude::*;
use gtk::{gio, glib};

use crate::ops::{Answer, Choice, Conflict};

/// Asks what to do with an item whose name is already taken in the folder.
pub async fn conflict(parent: Option<gtk::Window>, conflict: Conflict) -> Answer {
    let (heading, body, act, act_label) = if conflict.folders {
        (
            format!("A folder named “{}” is already here", conflict.name),
            "Merging adds the items to that folder. Items with the same name are asked about one by one.",
            "merge",
            "Merge",
        )
    } else {
        (
            format!("An item named “{}” is already here", conflict.name),
            "Replacing it overwrites what is there now.",
            "replace",
            "Replace",
        )
    };
    let dialog = adw::AlertDialog::new(Some(&heading), Some(body));
    dialog.add_responses(&[
        ("cancel", "Stop"),
        ("skip", "Skip"),
        ("both", "Keep Both"),
        (act, act_label),
    ]);
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("both"));
    if act == "replace" {
        dialog.set_response_appearance(act, adw::ResponseAppearance::Destructive);
    } else {
        dialog.set_response_appearance(act, adw::ResponseAppearance::Suggested);
    }
    let for_all = gtk::CheckButton::with_label("Do the same for the rest");
    for_all.set_halign(gtk::Align::Center);
    dialog.set_extra_child(Some(&for_all));
    let response = dialog.choose_future(parent.as_ref()).await;
    let choice = match response.as_str() {
        "skip" => Choice::Skip,
        "both" => Choice::KeepBoth,
        "merge" => Choice::Merge,
        "replace" => Choice::Replace,
        _ => Choice::Cancel,
    };
    Answer {
        choice,
        for_all: for_all.is_active(),
    }
}

/// Asks before something that cannot be undone; true to go ahead.
pub async fn confirm(
    parent: &impl IsA<gtk::Widget>,
    heading: &str,
    body: &str,
    action: &str,
) -> bool {
    let dialog = adw::AlertDialog::new(Some(heading), Some(body));
    dialog.add_responses(&[("cancel", "Cancel"), ("ok", action)]);
    dialog.set_response_appearance("ok", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog.choose_future(Some(parent)).await == "ok"
}

/// Asks for a name for a new or renamed item in `folder`. `current` is the name it has,
/// if any; the part before the extension starts selected, as in Finder.
pub async fn name(
    parent: &impl IsA<gtk::Widget>,
    heading: &str,
    action: &str,
    folder: &gio::File,
    initial: &str,
    current: Option<&str>,
    is_folder: bool,
) -> Option<String> {
    let dialog = adw::AlertDialog::new(Some(heading), None);
    dialog.add_responses(&[("cancel", "Cancel"), ("ok", action)]);
    dialog.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("ok"));
    dialog.set_close_response("cancel");

    let entry = gtk::Entry::builder()
        .text(initial)
        .activates_default(true)
        .width_chars(28)
        .build();
    let hint = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .visible(false)
        .build();
    hint.add_css_class("caption");
    let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
    content.append(&entry);
    content.append(&hint);
    dialog.set_extra_child(Some(&content));

    let check = glib::clone!(
        #[weak]
        dialog,
        #[weak]
        hint,
        #[strong]
        folder,
        #[strong(rename_to = current)]
        current.map(str::to_owned),
        move |entry: &gtk::Entry| {
            let text = entry.text();
            let name = text.trim();
            let (problem, note) = problem(&folder, name, current.as_deref());
            dialog.set_response_enabled("ok", problem.is_none() && !name.is_empty());
            if problem.is_some() {
                hint.add_css_class("error");
            } else {
                hint.remove_css_class("error");
            }
            let message = problem.or(note);
            hint.set_visible(message.is_some());
            hint.set_text(message.as_deref().unwrap_or_default());
        }
    );
    check(&entry);
    entry.connect_changed(check);

    // Selects the name without its extension once the entry shows.
    let stem = if is_folder {
        initial.chars().count()
    } else {
        crate::files::split_name(initial).0.chars().count()
    };
    entry.connect_map(move |entry| {
        entry.grab_focus();
        entry.select_region(0, stem as i32);
    });

    if dialog.choose_future(Some(parent)).await != "ok" {
        return None;
    }
    let name = entry.text().trim().to_owned();
    (!name.is_empty()).then_some(name)
}

/// Why a name cannot be used, or a note about it.
fn problem(
    folder: &gio::File,
    name: &str,
    current: Option<&str>,
) -> (Option<String>, Option<String>) {
    if name.contains('/') {
        return (Some("Names can't contain “/”.".into()), None);
    }
    if name == "." || name == ".." {
        return (Some(format!("“{name}” isn't a valid name.")), None);
    }
    if !name.is_empty()
        && Some(name) != current
        && folder.child(name).query_exists(gio::Cancellable::NONE)
    {
        return (Some(format!("“{name}” is already taken.")), None);
    }
    if name.starts_with('.') {
        return (None, Some("Names starting with a dot are hidden.".into()));
    }
    (None, None)
}

/// Tells what went wrong, listing a few of the failures.
pub fn errors(parent: &impl IsA<gtk::Widget>, heading: &str, errors: &[String]) {
    const LISTED: usize = 5;
    let mut body = errors
        .iter()
        .take(LISTED)
        .cloned()
        .collect::<Vec<_>>()
        .join("\n");
    if errors.len() > LISTED {
        body.push_str(&format!("\nand {} more", errors.len() - LISTED));
    }
    let dialog = adw::AlertDialog::new(Some(heading), Some(&body));
    dialog.add_response("ok", "OK");
    dialog.present(Some(parent));
}

/// App packages made for other Linux systems, by their content type, with the systems
/// they are made for.
const FOREIGN_PACKAGES: [(&str, &str); 2] = [
    ("application/vnd.debian.binary-package", "Debian and Ubuntu"),
    ("application/x-rpm", "Fedora and openSUSE"),
];

/// Says that no app here opens a file, and why when it is an app package for another
/// system.
pub fn cannot_open(parent: &impl IsA<gtk::Widget>, name: &str, content_type: &str) {
    let package = FOREIGN_PACKAGES
        .iter()
        .find(|(package, _)| gio::content_type_is_a(content_type, package));
    let (heading, body) = match package {
        Some((_, systems)) => (
            format!("Can't Install “{name}”"),
            format!(
                "This is an app package for {systems}. Kestrel is built on Arch Linux, \
                 so it can't install it: get the app made for Arch Linux instead."
            ),
        ),
        None => (
            format!("Can't Open “{name}”"),
            "No app on this computer opens this kind of file.".to_owned(),
        ),
    };
    let dialog = adw::AlertDialog::new(Some(&heading), Some(&body));
    dialog.add_response("ok", "OK");
    dialog.present(Some(parent));
}
