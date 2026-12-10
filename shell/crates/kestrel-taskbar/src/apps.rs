//! Apps in the middle of the taskbar.

use std::fs;
use std::process::Command;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{Align, Box as GBox, Button, Image, Orientation};

use crate::windows::Windows;

/// Apps pinned to the taskbar: desktop entry id, plus optional (name, icon) overrides
/// for apps whose own branding reads poorly at this size.
const PINNED: &[(&str, Option<(&str, &str)>)] = &[
    ("org.gnome.Nautilus", Some(("Files", "folder-blue"))),
    ("firefox", None),
    ("org.gnome.Console", None),
    ("org.gnome.TextEditor", None),
];

const ICON_SIZE: i32 = 30;

/// The pinned apps, in the middle of the taskbar.
pub fn widget(windows: Option<Rc<Windows>>) -> GBox {
    let container = GBox::new(Orientation::Horizontal, 4);
    container.add_css_class("apps");

    let mut items = Vec::new();
    for (id, overrides) in PINNED {
        let Some(mut entry) = DesktopEntry::load(id) else {
            continue;
        };
        if let Some((name, icon)) = overrides {
            entry.name = (*name).into();
            entry.icon = (*icon).into();
        }
        let entry = Rc::new(entry);
        let button = app_button(Rc::clone(&entry), windows.clone());
        container.append(&button);
        items.push((button, entry));
    }

    if let Some(windows) = &windows {
        mark_running(windows, &items);
        windows.connect_changed(move |windows| mark_running(windows, &items));
    }
    container
}

/// An app icon: brings the app's open window to the front, or launches the app.
/// A mark under the icon shows while the app is running.
fn app_button(entry: Rc<DesktopEntry>, windows: Option<Rc<Windows>>) -> Button {
    let icon = Image::from_icon_name(&entry.icon);
    icon.set_pixel_size(ICON_SIZE);

    let indicator = GBox::new(Orientation::Horizontal, 0);
    indicator.add_css_class("app-indicator");
    indicator.set_halign(Align::Center);

    let content = GBox::new(Orientation::Vertical, 2);
    content.append(&icon);
    content.append(&indicator);

    let button = Button::builder()
        .child(&content)
        .tooltip_text(&entry.name)
        .build();
    button.add_css_class("app-button");
    button.connect_clicked(move |_| {
        if windows
            .as_ref()
            .is_some_and(|w| w.activate(|app_id| entry.owns(app_id)))
        {
            return;
        }
        if let Err(err) = Command::new("gtk4-launch").arg(&entry.id).spawn() {
            eprintln!("kestrel-taskbar: failed to launch {}: {err}", entry.id);
        }
    });
    button
}

fn mark_running(windows: &Windows, items: &[(Button, Rc<DesktopEntry>)]) {
    for (button, entry) in items {
        if windows.is_open(|app_id| entry.owns(app_id)) {
            button.add_css_class("running");
        } else {
            button.remove_css_class("running");
        }
    }
}

/// The bits of a .desktop file the taskbar needs.
struct DesktopEntry {
    id: String,
    name: String,
    icon: String,
    wm_class: Option<String>,
}

impl DesktopEntry {
    fn load(id: &str) -> Option<Self> {
        let text = fs::read_to_string(format!("/usr/share/applications/{id}.desktop")).ok()?;
        let mut name = None;
        let mut icon = None;
        let mut wm_class = None;
        let mut in_main = false;
        for line in text.lines() {
            if line.starts_with('[') {
                in_main = line == "[Desktop Entry]";
            } else if in_main {
                if let Some(v) = line.strip_prefix("Name=") {
                    name.get_or_insert_with(|| v.to_owned());
                } else if let Some(v) = line.strip_prefix("Icon=") {
                    icon.get_or_insert_with(|| v.to_owned());
                } else if let Some(v) = line.strip_prefix("StartupWMClass=") {
                    wm_class.get_or_insert_with(|| v.to_owned());
                }
            }
        }
        Some(Self {
            id: id.to_owned(),
            name: name?,
            icon: icon.unwrap_or_else(|| "application-x-executable".into()),
            wm_class,
        })
    }

    /// Whether a window with this Wayland app id belongs to the app.
    fn owns(&self, app_id: &str) -> bool {
        app_id == self.id || self.wm_class.as_deref() == Some(app_id)
    }
}
