//! The apps pinned to the start menu and to the taskbar, kept in GSettings, and the menu
//! that pins or unpins an app in either place.

use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};

const START_SCHEMA: &str = "org.kestrel.start";
const TASKBAR_SCHEMA: &str = "org.kestrel.taskbar";
const KEY: &str = "pinned-apps";

#[derive(Clone, Copy)]
pub enum Place {
    Start,
    Taskbar,
}

pub struct Pins {
    start: Option<gio::Settings>,
    taskbar: Option<gio::Settings>,
}

impl Pins {
    pub fn new() -> Rc<Self> {
        Rc::new(Self {
            start: settings(START_SCHEMA),
            taskbar: settings(TASKBAR_SCHEMA),
        })
    }

    fn settings(&self, place: Place) -> Option<&gio::Settings> {
        match place {
            Place::Start => self.start.as_ref(),
            Place::Taskbar => self.taskbar.as_ref(),
        }
    }

    /// The desktop file ids pinned in a place, in order.
    pub fn ids(&self, place: Place) -> Vec<String> {
        self.settings(place).map_or_else(Vec::new, |settings| {
            settings.strv(KEY).iter().map(ToString::to_string).collect()
        })
    }

    pub fn set(&self, place: Place, ids: &[String]) {
        let Some(settings) = self.settings(place) else {
            return;
        };
        let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
        if let Err(err) = settings.set_strv(KEY, ids.as_slice()) {
            eprintln!("kestrel-launcher: cannot save pinned apps: {err}");
        }
    }

    /// Calls `f` whenever the apps pinned in a place change.
    pub fn connect_changed(&self, place: Place, f: impl Fn() + 'static) {
        if let Some(settings) = self.settings(place) {
            settings.connect_changed(Some(KEY), move |_, _| f());
        }
    }

    fn toggle(&self, place: Place, id: &str) {
        let mut ids = self.ids(place);
        match ids.iter().position(|pinned| pinned == id) {
            Some(index) => {
                ids.remove(index);
            }
            None => ids.push(id.to_owned()),
        }
        self.set(place, &ids);
    }

    /// The `pins.start` and `pins.taskbar` actions the menu uses, each taking a desktop
    /// file id.
    pub fn actions(self: &Rc<Self>) -> gio::SimpleActionGroup {
        let actions = gio::SimpleActionGroup::new();
        for (name, place) in [("start", Place::Start), ("taskbar", Place::Taskbar)] {
            let action = gio::SimpleAction::new(name, Some(glib::VariantTy::STRING));
            let pins = Rc::downgrade(self);
            action.connect_activate(move |_, id| {
                if let (Some(pins), Some(id)) = (pins.upgrade(), id.and_then(|id| id.str())) {
                    pins.toggle(place, id);
                }
            });
            actions.add_action(&action);
        }
        actions
    }

    /// Pins or unpins the app in the start menu and on the taskbar. The file manager stays
    /// in the start menu, as File Explorer does on Windows.
    pub fn menu(&self, id: &str) -> gio::Menu {
        let model = gio::Menu::new();
        let in_start = self.ids(Place::Start).iter().any(|pinned| pinned == id);
        if !(in_start && is_file_manager(id)) {
            let label = if in_start {
                "Unpin from Start"
            } else {
                "Pin to Start"
            };
            model.append_item(&item(label, "pins.start", id));
        }
        let on_taskbar = self.ids(Place::Taskbar).iter().any(|pinned| pinned == id);
        let label = if on_taskbar {
            "Unpin from Taskbar"
        } else {
            "Pin to Taskbar"
        };
        model.append_item(&item(label, "pins.taskbar", id));
        model
    }
}

fn item(label: &str, action: &str, id: &str) -> gio::MenuItem {
    let item = gio::MenuItem::new(Some(label), None);
    item.set_action_and_target_value(Some(action), Some(&id.to_variant()));
    item
}

fn is_file_manager(id: &str) -> bool {
    gio::AppInfo::default_for_type("inode/directory", false)
        .and_then(|app| app.id())
        .is_some_and(|file_manager| file_manager == id)
}

fn settings(schema: &str) -> Option<gio::Settings> {
    gio::SettingsSchemaSource::default()?.lookup(schema, true)?;
    Some(gio::Settings::new(schema))
}
