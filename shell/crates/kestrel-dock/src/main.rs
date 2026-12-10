//! Kestrel dock: pinned apps at the bottom of the screen.

mod windows;

use std::fs;
use std::process::Command;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{Align, Application, ApplicationWindow, Box as GBox, Button, Image, Orientation, glib};
use gtk4_layer_shell::{Edge, Layer, LayerShell};

use windows::Windows;

/// Apps pinned to the dock: desktop entry id, plus optional (name, icon) overrides
/// for apps whose own branding reads poorly in a dock.
const PINNED: &[(&str, Option<(&str, &str)>)] = &[
    ("org.gnome.Nautilus", Some(("Files", "folder-blue"))),
    ("firefox", None),
    ("org.gnome.Console", None),
    ("org.gnome.TextEditor", None),
];

const ICON_SIZE: i32 = 48;
/// Space between the dock and maximized windows above it.
const WINDOW_GAP: i32 = 3;
const BOTTOM_MARGIN: i32 = 12;
/// Room at the sides for the dock's shadow.
const SIDE_MARGIN: i32 = 8;

fn main() -> glib::ExitCode {
    let app = Application::builder()
        .application_id("org.kestrel.Dock")
        .build();
    app.connect_activate(build);
    app.run()
}

fn build(app: &Application) {
    kestrel_style::load();

    let window = ApplicationWindow::builder().application(app).build();
    window.add_css_class("kestrel-dock");
    window.init_layer_shell();
    window.set_layer(Layer::Top);
    window.set_anchor(Edge::Bottom, true);
    window.set_margin(Edge::Bottom, 0);
    window.auto_exclusive_zone_enable();

    let dock = GBox::new(Orientation::Horizontal, 6);
    dock.add_css_class("dock");
    // The window reserves its whole height, so the top margin is the gap to windows.
    dock.set_margin_top(WINDOW_GAP);
    dock.set_margin_bottom(BOTTOM_MARGIN);
    dock.set_margin_start(SIDE_MARGIN);
    dock.set_margin_end(SIDE_MARGIN);

    let windows = Windows::connect();
    if windows.is_none() {
        eprintln!("kestrel-dock: no window list from the compositor, icons only launch apps");
    }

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
        let button = dock_item(Rc::clone(&entry), windows.clone());
        dock.append(&button);
        items.push((button, entry));
    }

    if let Some(windows) = &windows {
        mark_running(windows, &items);
        windows.connect_changed(move |windows| mark_running(windows, &items));
    }

    window.set_child(Some(&dock));
    window.present();
}

/// A dock icon: brings the app's open window to the front, or launches the app.
/// A dot under the icon shows while the app is running.
fn dock_item(entry: Rc<DesktopEntry>, windows: Option<Rc<Windows>>) -> Button {
    let icon = Image::from_icon_name(&entry.icon);
    icon.set_pixel_size(ICON_SIZE);

    let indicator = GBox::new(Orientation::Horizontal, 0);
    indicator.add_css_class("dock-indicator");
    indicator.set_halign(Align::Center);

    let content = GBox::new(Orientation::Vertical, 3);
    content.append(&icon);
    content.append(&indicator);

    let button = Button::builder()
        .child(&content)
        .tooltip_text(&entry.name)
        .build();
    button.add_css_class("dock-item");
    button.connect_clicked(move |_| {
        if windows
            .as_ref()
            .is_some_and(|w| w.activate(|app_id| entry.owns(app_id)))
        {
            return;
        }
        if let Err(err) = Command::new("gtk4-launch").arg(&entry.id).spawn() {
            eprintln!("kestrel-dock: failed to launch {}: {err}", entry.id);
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

/// The bits of a .desktop file the dock needs.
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
