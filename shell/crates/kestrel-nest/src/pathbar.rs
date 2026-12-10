//! The path bar: the folders leading to the one shown, each a click away. Ctrl+L or a
//! click on its empty part turns it into a field to type a path or address in.

use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use crate::places::{self, Location};
use crate::window::Window;

pub struct PathBar {
    window: Weak<Window>,
    pub widget: gtk::Stack,
    crumbs: gtk::Box,
    scroller: gtk::ScrolledWindow,
    entry: gtk::Entry,
}

impl PathBar {
    pub fn new(window: Weak<Window>) -> Rc<Self> {
        let crumbs = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        crumbs.add_css_class("crumbs");
        let scroller = gtk::ScrolledWindow::builder()
            .child(&crumbs)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .hscrollbar_policy(gtk::PolicyType::External)
            .propagate_natural_width(true)
            .hexpand(true)
            .build();
        let entry = gtk::Entry::builder().hexpand(true).build();
        entry.add_css_class("location");
        let widget = gtk::Stack::builder()
            .transition_type(gtk::StackTransitionType::Crossfade)
            .transition_duration(120)
            .hexpand(true)
            .build();
        widget.add_named(&scroller, Some("crumbs"));
        widget.add_named(&entry, Some("entry"));
        widget.add_css_class("pathbar");
        let bar = Rc::new(Self {
            window,
            widget,
            crumbs,
            scroller,
            entry,
        });
        bar.connect();
        bar
    }

    fn connect(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.entry.connect_activate(move |entry| {
            if let Some(bar) = weak.upgrade()
                && let Some(window) = bar.window.upgrade()
            {
                window.go_to_text(&entry.text());
            }
        });
        self.entry
            .connect_changed(|entry| entry.remove_css_class("error"));
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape
                && let Some(bar) = weak.upgrade()
            {
                bar.stop_editing();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        self.entry.add_controller(keys);
        let focus = gtk::EventControllerFocus::new();
        let weak = Rc::downgrade(self);
        focus.connect_leave(move |_| {
            if let Some(bar) = weak.upgrade() {
                bar.stop_editing();
            }
        });
        self.entry.add_controller(focus);

        // A click beside the crumbs edits the path.
        let click = gtk::GestureClick::new();
        let weak = Rc::downgrade(self);
        click.connect_released(move |gesture, _, x, y| {
            let Some(bar) = weak.upgrade() else {
                return;
            };
            let picked = bar.scroller.pick(x, y, gtk::PickFlags::DEFAULT);
            let on_crumb = picked.is_some_and(|picked| {
                picked.is::<gtk::Button>() || picked.ancestor(gtk::Button::static_type()).is_some()
            });
            if !on_crumb {
                gesture.set_state(gtk::EventSequenceState::Claimed);
                bar.edit();
            }
        });
        self.scroller.add_controller(click);
    }

    pub fn set_location(&self, location: &Location) {
        while let Some(child) = self.crumbs.first_child() {
            self.crumbs.remove(&child);
        }
        let chain = match location {
            Location::Applications => vec![None],
            Location::Folder(folder) => chain(folder).into_iter().map(Some).collect(),
        };
        let last = chain.len().saturating_sub(1);
        for (i, folder) in chain.into_iter().enumerate() {
            if i > 0 {
                let separator = gtk::Image::from_icon_name("go-next-symbolic");
                separator.add_css_class("separator");
                self.crumbs.append(&separator);
            }
            let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            let (icon, name) = match &folder {
                Some(folder) => (places::icon(folder), places::name(folder)),
                None => ("view-app-grid-symbolic", "Applications".into()),
            };
            if i == 0 {
                content.append(&gtk::Image::from_icon_name(icon));
            }
            content.append(&gtk::Label::new(Some(&name)));
            let crumb = gtk::Button::builder().child(&content).build();
            crumb.add_css_class("flat");
            crumb.add_css_class("crumb");
            if i == last {
                crumb.add_css_class("current");
            }
            if let Some(folder) = folder {
                let window = self.window.clone();
                crumb.connect_clicked(move |_| {
                    if let Some(window) = window.upgrade() {
                        window.go(Location::Folder(folder.clone()));
                    }
                });
            }
            self.crumbs.append(&crumb);
        }
        // Shows the end of a long path.
        let adjustment = self.scroller.hadjustment();
        glib::idle_add_local_once(move || adjustment.set_value(adjustment.upper()));
        self.stop_editing();
    }

    pub fn edit(&self) {
        let text = self
            .window
            .upgrade()
            .and_then(|window| window.location().folder().map(editable))
            .unwrap_or_default();
        self.entry.set_text(&text);
        self.widget.set_visible_child_name("entry");
        self.entry.grab_focus();
        self.entry.select_region(0, -1);
    }

    fn stop_editing(&self) {
        if self.widget.visible_child_name().as_deref() == Some("entry") {
            self.widget.set_visible_child_name("crumbs");
            if let Some(window) = self.window.upgrade() {
                window.view().focus();
            }
        }
    }

    /// The typed place could not be opened.
    pub fn reject(&self) {
        self.entry.add_css_class("error");
        self.entry.error_bell();
    }
}

/// The folders from the top to `folder`: from Home for folders in it, from the Trash for
/// items in it, otherwise from the computer's top.
fn chain(folder: &gio::File) -> Vec<gio::File> {
    let home = places::home();
    let mut chain = vec![folder.clone()];
    let mut current = folder.clone();
    while !current.equal(&home) && !places::is_trash(&current) {
        let Some(parent) = current.parent() else {
            break;
        };
        chain.push(parent.clone());
        current = parent;
    }
    chain.reverse();
    chain
}

/// A folder as the user would type it: "~/Documents" for folders in Home.
fn editable(folder: &gio::File) -> String {
    let home = places::home();
    if folder.equal(&home) {
        return "~/".into();
    }
    match home.relative_path(folder) {
        Some(path) => format!("~/{}/", path.display()),
        None => {
            let name = folder.parse_name().to_string();
            if name.ends_with('/') {
                name
            } else {
                format!("{name}/")
            }
        }
    }
}

/// What a typed path or address points at, relative to `current` if neither.
pub fn parse(text: &str, current: Option<&gio::File>) -> Option<gio::File> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if text == "~" {
        return Some(places::home());
    }
    if let Some(rest) = text.strip_prefix("~/") {
        return Some(places::home().resolve_relative_path(rest));
    }
    if text.starts_with('/') || text.contains("://") || text.starts_with("trash:") {
        return Some(gio::File::for_parse_name(text));
    }
    current.map(|folder| folder.resolve_relative_path(text))
}
