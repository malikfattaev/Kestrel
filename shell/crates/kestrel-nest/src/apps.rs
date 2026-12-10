//! Applications: every installed app, like the Applications folder on a Mac. An app
//! opens with a double click; right-click pins it to the start menu or the taskbar.

use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::{gdk, gio, glib, graphene};

use crate::window::Window;

const ICON: i32 = 64;
const PINS_KEY: &str = "pinned-apps";
const START_SCHEMA: &str = "org.kestrel.start";
const TASKBAR_SCHEMA: &str = "org.kestrel.taskbar";

pub struct Apps {
    window: Weak<Window>,
    pub widget: gtk::ScrolledWindow,
    store: gio::ListStore,
    words: Rc<std::cell::RefCell<Vec<String>>>,
    filter: gtk::CustomFilter,
    filtered: gtk::FilterListModel,
    selection: gtk::SingleSelection,
    grid: gtk::GridView,
}

impl Apps {
    pub fn new(window: Weak<Window>) -> Rc<Self> {
        let store = gio::ListStore::new::<gio::AppInfo>();
        let words: Rc<std::cell::RefCell<Vec<String>>> = Rc::default();
        let filter = gtk::CustomFilter::new(glib::clone!(
            #[strong]
            words,
            move |item| {
                let words = words.borrow();
                words.is_empty()
                    || item
                        .downcast_ref::<gio::AppInfo>()
                        .is_some_and(|app| matches(app, &words))
            }
        ));
        let filtered = gtk::FilterListModel::new(Some(store.clone()), Some(filter.clone()));
        let selection = gtk::SingleSelection::builder()
            .model(&filtered)
            .autoselect(false)
            .can_unselect(true)
            .build();
        Rc::new_cyclic(|this: &Weak<Self>| {
            let grid = gtk::GridView::builder()
                .model(&selection)
                .factory(&factory(this.clone()))
                .max_columns(64)
                .build();
            grid.add_css_class("nest-grid");
            let widget = gtk::ScrolledWindow::builder()
                .child(&grid)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .vexpand(true)
                .build();
            Self {
                window,
                widget,
                store,
                words,
                filter,
                filtered,
                selection,
                grid,
            }
        })
    }

    pub fn connect(self: &Rc<Self>) {
        self.load();
        let weak = Rc::downgrade(self);
        gio::AppInfoMonitor::get().connect_changed(move |_| {
            if let Some(apps) = weak.upgrade() {
                apps.load();
            }
        });
        let weak = Rc::downgrade(self);
        self.grid.connect_activate(move |_, position| {
            if let Some(apps) = weak.upgrade()
                && let Some(app) = apps.filtered.item(position).and_downcast::<gio::AppInfo>()
                && let Some(window) = apps.window.upgrade()
            {
                window.launch_app(&app);
            }
        });
        let weak = Rc::downgrade(self);
        self.filtered.connect_items_changed(move |_, _, _, _| {
            if let Some(window) = weak.upgrade().and_then(|apps| apps.window.upgrade()) {
                window.update_status();
            }
        });
    }

    fn load(&self) {
        let mut apps: Vec<gio::AppInfo> = gio::AppInfo::all()
            .into_iter()
            .filter(|app| app.should_show())
            .collect();
        apps.sort_by_cached_key(|app| app.display_name().to_lowercase());
        self.store.splice(0, self.store.n_items(), &apps);
    }

    pub fn search(&self, query: &str) {
        self.words
            .replace(query.split_whitespace().map(str::to_lowercase).collect());
        self.filter.changed(gtk::FilterChange::Different);
    }

    pub fn count(&self) -> u32 {
        self.filtered.n_items()
    }

    pub fn focus(&self) {
        if let Some(root) = self.grid.root() {
            root.set_focus(Some(&self.grid));
        }
    }

    fn show_menu(&self, position: u32, widget: &gtk::Widget, x: f64, y: f64) {
        self.selection.set_selected(position);
        let Some(app) = self.filtered.item(position).and_downcast::<gio::AppInfo>() else {
            return;
        };
        let Some(id) = app.id() else {
            return;
        };
        let menu = gio::Menu::new();
        menu.append_item(&item("Open", "win.launch-app", &id));
        let pins = gio::Menu::new();
        let in_start = pinned(START_SCHEMA, &id);
        if let Some(in_start) = in_start
            && !(in_start && is_file_manager(&id))
        {
            let label = if in_start {
                "Unpin from Start"
            } else {
                "Pin to Start"
            };
            pins.append_item(&item(label, "win.pin-start", &id));
        }
        if let Some(on_taskbar) = pinned(TASKBAR_SCHEMA, &id) {
            let label = if on_taskbar {
                "Unpin from Taskbar"
            } else {
                "Pin to Taskbar"
            };
            pins.append_item(&item(label, "win.pin-taskbar", &id));
        }
        if pins.n_items() > 0 {
            menu.append_section(None, &pins);
        }
        let Some(point) =
            widget.compute_point(&self.widget, &graphene::Point::new(x as f32, y as f32))
        else {
            return;
        };
        crate::view::popup_menu(
            &self.widget,
            &menu,
            f64::from(point.x()),
            f64::from(point.y()),
        );
    }
}

fn matches(app: &gio::AppInfo, words: &[String]) -> bool {
    let mut text = app.display_name().to_lowercase();
    if let Some(app) = app.downcast_ref::<gio_unix::DesktopAppInfo>() {
        for keyword in app.keywords() {
            text.push(' ');
            text.push_str(&keyword.to_lowercase());
        }
    }
    words.iter().all(|word| text.contains(word.as_str()))
}

fn item(label: &str, action: &str, id: &str) -> gio::MenuItem {
    let item = gio::MenuItem::new(Some(label), None);
    item.set_action_and_target_value(Some(action), Some(&id.to_variant()));
    item
}

fn settings(schema: &str) -> Option<gio::Settings> {
    gio::SettingsSchemaSource::default()?.lookup(schema, true)?;
    Some(gio::Settings::new(schema))
}

/// Whether the app is pinned in a place, or None if that place is not installed.
fn pinned(schema: &str, id: &str) -> Option<bool> {
    let settings = settings(schema)?;
    Some(settings.strv(PINS_KEY).iter().any(|pin| pin == id))
}

/// Pins the app in a place, or unpins it if pinned.
pub fn toggle_pin(start: bool, id: &str) {
    let Some(settings) = settings(if start { START_SCHEMA } else { TASKBAR_SCHEMA }) else {
        return;
    };
    let mut pins: Vec<String> = settings
        .strv(PINS_KEY)
        .iter()
        .map(ToString::to_string)
        .collect();
    match pins.iter().position(|pin| pin == id) {
        Some(index) if !(start && is_file_manager(id)) => {
            pins.remove(index);
        }
        Some(_) => return,
        None => pins.push(id.to_owned()),
    }
    let pins: Vec<&str> = pins.iter().map(String::as_str).collect();
    if let Err(err) = settings.set_strv(PINS_KEY, pins.as_slice()) {
        eprintln!("kestrel-nest: cannot save pinned apps: {err}");
    }
}

/// The file manager stays in the start menu, as File Explorer does on Windows.
fn is_file_manager(id: &str) -> bool {
    gio::AppInfo::default_for_type("inode/directory", false)
        .and_then(|app| app.id())
        .is_some_and(|file_manager| file_manager == id)
}

fn factory(apps: Weak<Apps>) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(move |_, cell| {
        let Some(cell) = cell.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let image = gtk::Image::builder().pixel_size(ICON).build();
        image.add_css_class("icon");
        let label = gtk::Label::builder()
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .lines(2)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .justify(gtk::Justification::Center)
            .width_chars(12)
            .max_width_chars(12)
            .build();
        let content = gtk::Box::new(gtk::Orientation::Vertical, 4);
        content.add_css_class("grid-item");
        content.append(&image);
        content.append(&label);
        cell.set_child(Some(&content));

        let click = gtk::GestureClick::builder()
            .button(gdk::BUTTON_SECONDARY)
            .build();
        let weak = apps.clone();
        let cell = cell.downgrade();
        click.connect_pressed(move |gesture, _, x, y| {
            gesture.set_state(gtk::EventSequenceState::Claimed);
            if let (Some(apps), Some(cell), Some(widget)) =
                (weak.upgrade(), cell.upgrade(), gesture.widget())
            {
                apps.show_menu(cell.position(), &widget, x, y);
            }
        });
        content.add_controller(click);
    });
    factory.connect_bind(|_, cell| {
        let Some(cell) = cell.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let (Some(app), Some(content)) = (
            cell.item().and_downcast::<gio::AppInfo>(),
            cell.child().and_downcast::<gtk::Box>(),
        ) else {
            return;
        };
        if let Some(image) = content.first_child().and_downcast::<gtk::Image>() {
            match app.icon() {
                Some(icon) => image.set_from_gicon(&icon),
                None => image.set_icon_name(Some("application-x-executable")),
            }
        }
        if let Some(label) = content.last_child().and_downcast::<gtk::Label>() {
            label.set_text(&app.display_name());
        }
    });
    factory
}
