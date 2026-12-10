//! Kestrel launcher: a search bar in the middle of the screen, like Spotlight. Typing part
//! of an app's name lists it; Enter or a click opens it, right-click pins it to the taskbar.
//! Escape or a click elsewhere hides the bar.
//!
//! The session starts it hidden (`--background`); running `kestrel-launcher` shows or
//! hides it.

mod search;

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;

use gio_unix::DesktopAppInfo;
use gtk::prelude::*;
use gtk::{
    Align, Application, ApplicationWindow, Box as GBox, Entry, EventControllerKey, GestureClick,
    Image, Label, ListBox, Orientation, PopoverMenu, PropagationPhase, Separator, gdk, gio, glib,
    graphene, pango,
};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

const APP_ID: &str = "org.kestrel.Launcher";
const MAX_RESULTS: usize = 7;
const ICON_SIZE: i32 = 32;
/// Space above the bar, as a share of the screen's height.
const TOP_SHARE: f64 = 0.22;
/// The taskbar's pinned apps.
const TASKBAR_SCHEMA: &str = "org.kestrel.taskbar";
const PINNED_KEY: &str = "pinned-apps";

fn main() -> glib::ExitCode {
    let app = Application::builder().application_id(APP_ID).build();
    app.add_main_option(
        "background",
        glib::Char::from(0),
        glib::OptionFlags::NONE,
        glib::OptionArg::None,
        "Start hidden, ready to show",
        None,
    );
    let background = Rc::new(Cell::new(false));
    app.connect_handle_local_options(glib::clone!(
        #[strong]
        background,
        move |_, options| {
            background.set(options.contains("background"));
            std::ops::ControlFlow::Continue(())
        }
    ));

    let launcher: Rc<OnceCell<Rc<Launcher>>> = Rc::default();
    app.connect_activate(move |app| {
        let launcher = launcher.get_or_init(|| Launcher::new(app));
        // Started by the session: stay hidden until asked.
        if !background.replace(false) {
            launcher.toggle();
        }
    });
    app.run()
}

struct Launcher {
    window: ApplicationWindow,
    panel: GBox,
    entry: Entry,
    separator: Separator,
    results: ListBox,
    menu: PopoverMenu,
    pins: Option<gio::Settings>,
    /// Every app that can be opened, read again each time the bar shows.
    apps: RefCell<Vec<DesktopAppInfo>>,
    /// The apps in the result rows, in order.
    shown: RefCell<Vec<DesktopAppInfo>>,
}

impl Launcher {
    fn new(app: &Application) -> Rc<Self> {
        kestrel_style::load();

        let entry = Entry::builder()
            .placeholder_text("Search apps")
            .primary_icon_name("system-search-symbolic")
            .hexpand(true)
            .build();
        let separator = Separator::new(Orientation::Horizontal);
        let results = ListBox::new();
        results.add_css_class("launcher-results");

        let panel = GBox::new(Orientation::Vertical, 0);
        panel.add_css_class("launcher");
        panel.set_halign(Align::Center);
        panel.set_valign(Align::Start);
        panel.append(&entry);
        panel.append(&separator);
        panel.append(&results);

        // The whole screen, so a click anywhere around the bar can hide it.
        let backdrop = GBox::new(Orientation::Vertical, 0);
        backdrop.append(&panel);

        let window = ApplicationWindow::builder()
            .application(app)
            .child(&backdrop)
            .hide_on_close(true)
            .build();
        window.add_css_class("kestrel-launcher");
        window.init_layer_shell();
        window.set_namespace(Some("kestrel-launcher"));
        window.set_layer(Layer::Overlay);
        window.set_keyboard_mode(KeyboardMode::Exclusive);
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            window.set_anchor(edge, true);
        }
        // Over the taskbar too.
        window.set_exclusive_zone(-1);

        let menu = PopoverMenu::from_model(None::<&gio::MenuModel>);
        kestrel_style::fade_in(&menu);
        menu.set_parent(&results);
        menu.set_has_arrow(false);

        let launcher = Rc::new(Self {
            window,
            panel,
            entry,
            separator,
            results,
            menu,
            pins: taskbar_settings(),
            apps: RefCell::default(),
            shown: RefCell::default(),
        });
        launcher.connect_signals(&backdrop);
        launcher
    }

    fn connect_signals(self: &Rc<Self>, backdrop: &GBox) {
        self.entry.connect_changed(glib::clone!(
            #[weak(rename_to = launcher)]
            self,
            move |_| launcher.update_results()
        ));
        self.entry.connect_activate(glib::clone!(
            #[weak(rename_to = launcher)]
            self,
            move |_| {
                if let Some(row) = launcher.results.selected_row() {
                    launcher.open(row.index());
                }
            }
        ));
        self.results.connect_row_activated(glib::clone!(
            #[weak(rename_to = launcher)]
            self,
            move |_, row| launcher.open(row.index())
        ));

        let keys = EventControllerKey::new();
        keys.set_propagation_phase(PropagationPhase::Capture);
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = launcher)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, _| match key {
                gdk::Key::Escape => {
                    launcher.hide();
                    glib::Propagation::Stop
                }
                gdk::Key::Down => {
                    launcher.move_selection(1);
                    glib::Propagation::Stop
                }
                gdk::Key::Up => {
                    launcher.move_selection(-1);
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        ));
        self.window.add_controller(keys);

        let outside = GestureClick::new();
        outside.connect_pressed(glib::clone!(
            #[weak(rename_to = launcher)]
            self,
            #[weak]
            backdrop,
            move |_, _, x, y| {
                let point = graphene::Point::new(x as f32, y as f32);
                let inside = launcher
                    .panel
                    .compute_bounds(&backdrop)
                    .is_some_and(|bounds| bounds.contains_point(&point));
                if !inside && !launcher.menu.is_visible() {
                    launcher.hide();
                }
            }
        ));
        backdrop.add_controller(outside);

        let secondary = GestureClick::builder()
            .button(gdk::BUTTON_SECONDARY)
            .build();
        secondary.connect_pressed(glib::clone!(
            #[weak(rename_to = launcher)]
            self,
            move |_, _, x, y| launcher.show_menu(x, y)
        ));
        self.results.add_controller(secondary);

        let actions = gio::SimpleActionGroup::new();
        let toggle_pin = gio::SimpleAction::new("toggle-pin", Some(glib::VariantTy::STRING));
        toggle_pin.connect_activate(glib::clone!(
            #[weak(rename_to = launcher)]
            self,
            move |_, id| {
                if let Some(id) = id.and_then(|id| id.str()) {
                    launcher.toggle_pin(id);
                }
            }
        ));
        actions.add_action(&toggle_pin);
        self.window.insert_action_group("launcher", Some(&actions));
    }

    fn toggle(&self) {
        if self.window.is_visible() {
            self.hide();
        } else {
            self.show();
        }
    }

    fn show(&self) {
        self.apps.replace(
            gio::AppInfo::all()
                .into_iter()
                .filter(|app| app.should_show())
                .filter_map(|app| app.downcast::<DesktopAppInfo>().ok())
                .collect(),
        );
        self.entry.set_text("");
        self.update_results();
        let monitor = WidgetExt::display(&self.window)
            .monitors()
            .item(0)
            .and_downcast::<gdk::Monitor>();
        if let Some(monitor) = monitor {
            let height = f64::from(monitor.geometry().height());
            self.panel
                .set_margin_top((height * TOP_SHARE).round() as i32);
        }
        self.window.present();
        self.entry.grab_focus();
    }

    fn hide(&self) {
        self.menu.popdown();
        self.window.set_visible(false);
    }

    /// Lists the apps matching what was typed, best first, and selects the first.
    fn update_results(&self) {
        while let Some(row) = self.results.row_at_index(0) {
            self.results.remove(&row);
        }
        let query = self.entry.text();
        let mut matches: Vec<(u8, String, DesktopAppInfo)> = self
            .apps
            .borrow()
            .iter()
            .filter_map(|app| {
                let name = app.display_name().to_string();
                let rank = search::rank(&query, &name, &other_words(app))?;
                Some((rank, name.to_lowercase(), app.clone()))
            })
            .collect();
        matches.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
        let shown: Vec<DesktopAppInfo> = matches
            .into_iter()
            .take(MAX_RESULTS)
            .map(|(_, _, app)| app)
            .collect();

        for app in &shown {
            self.results.append(&result_row(app));
        }
        self.separator.set_visible(!shown.is_empty());
        self.results.set_visible(!shown.is_empty());
        self.results
            .select_row(self.results.row_at_index(0).as_ref());
        self.shown.replace(shown);
    }

    fn move_selection(&self, step: i32) {
        let count = self.shown.borrow().len() as i32;
        if count == 0 {
            return;
        }
        let current = self.results.selected_row().map_or(-1, |row| row.index());
        let next = (current + step).clamp(0, count - 1);
        self.results
            .select_row(self.results.row_at_index(next).as_ref());
    }

    fn open(&self, index: i32) {
        let Some(app) = usize::try_from(index)
            .ok()
            .and_then(|index| self.shown.borrow().get(index).cloned())
        else {
            return;
        };
        let context = WidgetExt::display(&self.window).app_launch_context();
        if let Err(err) = app.launch(&[], Some(&context)) {
            eprintln!("kestrel-launcher: cannot open {}: {err}", app_id(&app));
        }
        self.hide();
    }

    /// The menu of the result row under the pointer: pins or unpins its app.
    fn show_menu(&self, x: f64, y: f64) {
        let (Some(pins), Some(row)) = (&self.pins, self.results.row_at_y(y as i32)) else {
            return;
        };
        let Some(app) = self.shown.borrow().get(row.index() as usize).cloned() else {
            return;
        };
        self.results.select_row(Some(&row));
        let id = app_id(&app);
        let pinned = pins.strv(PINNED_KEY).iter().any(|pin| pin == id.as_str());
        let label = if pinned {
            "Unpin from Taskbar"
        } else {
            "Pin to Taskbar"
        };
        let item = gio::MenuItem::new(Some(label), None);
        item.set_action_and_target_value(Some("launcher.toggle-pin"), Some(&id.to_variant()));
        let model = gio::Menu::new();
        model.append_item(&item);
        self.menu.set_menu_model(Some(&model));
        self.menu
            .set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        self.menu.popup();
    }

    fn toggle_pin(&self, id: &str) {
        let Some(pins) = &self.pins else {
            return;
        };
        let mut pinned: Vec<String> = pins
            .strv(PINNED_KEY)
            .iter()
            .map(ToString::to_string)
            .collect();
        match pinned.iter().position(|pin| pin == id) {
            Some(index) => {
                pinned.remove(index);
            }
            None => pinned.push(id.to_owned()),
        }
        let pinned: Vec<&str> = pinned.iter().map(String::as_str).collect();
        if let Err(err) = pins.set_strv(PINNED_KEY, pinned.as_slice()) {
            eprintln!("kestrel-launcher: cannot save pinned apps: {err}");
        }
    }
}

fn result_row(app: &DesktopAppInfo) -> GBox {
    let icon = app.icon().map_or_else(
        || Image::from_icon_name("application-x-executable"),
        |icon| Image::from_gicon(&icon),
    );
    icon.set_pixel_size(ICON_SIZE);

    let name = Label::builder()
        .label(app.display_name())
        .xalign(0.0)
        .ellipsize(pango::EllipsizeMode::End)
        .build();
    name.add_css_class("launcher-name");
    let text = GBox::new(Orientation::Vertical, 0);
    text.set_valign(Align::Center);
    text.append(&name);
    if let Some(kind) = app
        .generic_name()
        .filter(|kind| *kind != app.display_name())
    {
        let kind = Label::builder()
            .label(kind)
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::End)
            .build();
        kind.add_css_class("launcher-kind");
        text.append(&kind);
    }

    let row = GBox::new(Orientation::Horizontal, 12);
    row.append(&icon);
    row.append(&text);
    row
}

/// Words that also find the app: what kind of app it is, its keywords, its command.
fn other_words(app: &DesktopAppInfo) -> Vec<String> {
    let mut words: Vec<String> = app.keywords().iter().map(ToString::to_string).collect();
    words.extend(app.generic_name().map(Into::into));
    words.extend(
        app.executable()
            .map(|path| path.to_string_lossy().into_owned()),
    );
    words
}

fn app_id(app: &DesktopAppInfo) -> String {
    app.id().map(Into::into).unwrap_or_default()
}

fn taskbar_settings() -> Option<gio::Settings> {
    gio::SettingsSchemaSource::default()?.lookup(TASKBAR_SCHEMA, true)?;
    Some(gio::Settings::new(TASKBAR_SCHEMA))
}
