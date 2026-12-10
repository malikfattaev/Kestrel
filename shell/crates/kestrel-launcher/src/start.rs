//! The start menu, above the start button: a search field, the apps pinned to the menu,
//! and along the bottom the user, About, Settings and the power menu. Typing searches
//! every app; the arrow keys move through the grid and Enter opens the selected app.
//! Escape, a click elsewhere or opening something closes the menu.

use std::cell::RefCell;
use std::rc::Rc;

use gio_unix::DesktopAppInfo;
use gtk::prelude::*;
use gtk::{
    Align, Application, ApplicationWindow, Box as GBox, Button, Entry, EventControllerKey, FlowBox,
    GestureClick, Label, MenuButton, Orientation, PropagationPhase, SelectionMode, gdk, gio, glib,
    graphene, pango,
};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use kestrel_style::{TASKBAR_MARGIN, TASKBAR_WINDOW_GAP};

use crate::{apps, power};

const SCHEMA: &str = "org.kestrel.start";
const PINNED_KEY: &str = "pinned-apps";
/// The round buttons beside the power button: their icon and the app each one opens.
const SHORTCUTS: [(&str, &str); 2] = [
    ("help-about-symbolic", "org.kestrel.About.desktop"),
    ("emblem-system-symbolic", "org.kestrel.Settings.desktop"),
];
const COLUMNS: u32 = 5;
const ROWS: u32 = 2;
const ICON_SIZE: i32 = 40;

pub struct StartMenu {
    window: ApplicationWindow,
    panel: GBox,
    entry: Entry,
    heading: Label,
    grid: FlowBox,
    empty: Label,
    /// The footer buttons that open an app, with that app's desktop id.
    shortcuts: Vec<(Button, &'static str)>,
    power: MenuButton,
    pins: Option<gio::Settings>,
    /// Every app that can be opened, read again each time the menu shows.
    apps: RefCell<Vec<DesktopAppInfo>>,
    /// The apps in the grid, in order.
    shown: RefCell<Vec<DesktopAppInfo>>,
}

impl StartMenu {
    pub fn new(app: &Application) -> Rc<Self> {
        let entry = Entry::builder()
            .placeholder_text("Search apps")
            .primary_icon_name("system-search-symbolic")
            .build();
        let heading = Label::builder().xalign(0.0).build();
        heading.add_css_class("start-heading");
        let grid = FlowBox::builder()
            .min_children_per_line(COLUMNS)
            .max_children_per_line(COLUMNS)
            .homogeneous(true)
            .selection_mode(SelectionMode::Single)
            .valign(Align::Start)
            .build();
        grid.add_css_class("start-grid");
        let empty = Label::builder()
            .label("No apps found")
            .vexpand(true)
            .build();
        empty.add_css_class("start-empty");
        // Keeps room for every row, so the menu does not jump while typing.
        let results = GBox::new(Orientation::Vertical, 0);
        results.add_css_class("start-results");
        results.append(&grid);
        results.append(&empty);

        let body = GBox::new(Orientation::Vertical, 0);
        body.add_css_class("start-body");
        body.append(&entry);
        body.append(&heading);
        body.append(&results);

        let spacer = GBox::new(Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        let footer = GBox::new(Orientation::Horizontal, 4);
        footer.add_css_class("start-footer");
        footer.append(&user_badge());
        footer.append(&spacer);
        let shortcuts = SHORTCUTS
            .into_iter()
            .map(|(icon, app)| {
                let button = Button::builder().icon_name(icon).build();
                button.add_css_class("start-action");
                footer.append(&button);
                (button, app)
            })
            .collect();

        let panel = GBox::new(Orientation::Vertical, 0);
        panel.add_css_class("start-menu");
        panel.set_halign(Align::Start);
        panel.set_valign(Align::End);
        panel.set_vexpand(true);
        // Beside the start button, as far above the taskbar as the taskbar is above the
        // screen edge.
        panel.set_margin_start(TASKBAR_MARGIN);
        panel.set_margin_bottom(TASKBAR_MARGIN - TASKBAR_WINDOW_GAP);
        panel.append(&body);
        panel.append(&footer);

        // Everything above the taskbar, so a click anywhere around the menu can close it.
        let backdrop = GBox::new(Orientation::Vertical, 0);
        backdrop.append(&panel);

        let window = ApplicationWindow::builder()
            .application(app)
            .child(&backdrop)
            .hide_on_close(true)
            .build();
        window.add_css_class("kestrel-launcher");
        window.init_layer_shell();
        window.set_namespace(Some("kestrel-start"));
        window.set_layer(Layer::Overlay);
        window.set_keyboard_mode(KeyboardMode::Exclusive);
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            window.set_anchor(edge, true);
        }

        let menu = Rc::new_cyclic(|menu: &std::rc::Weak<Self>| {
            let menu = menu.clone();
            let power = power::button(move || {
                if let Some(menu) = menu.upgrade() {
                    menu.hide();
                }
            });
            footer.append(&power);
            Self {
                window,
                panel,
                entry,
                heading,
                grid,
                empty,
                shortcuts,
                power,
                pins: start_settings(),
                apps: RefCell::default(),
                shown: RefCell::default(),
            }
        });
        menu.connect_signals(&backdrop);
        menu
    }

    fn connect_signals(self: &Rc<Self>, backdrop: &GBox) {
        self.entry.connect_changed(glib::clone!(
            #[weak(rename_to = menu)]
            self,
            move |_| menu.update()
        ));
        self.entry.connect_activate(glib::clone!(
            #[weak(rename_to = menu)]
            self,
            move |_| {
                if let Some(index) = menu.selected() {
                    menu.open(index);
                }
            }
        ));
        self.grid.connect_child_activated(glib::clone!(
            #[weak(rename_to = menu)]
            self,
            move |_, child| menu.open(child.index())
        ));
        for (button, app) in &self.shortcuts {
            let app = *app;
            button.connect_clicked(glib::clone!(
                #[weak(rename_to = menu)]
                self,
                move |_| {
                    if let Some(app) = DesktopAppInfo::new(app) {
                        apps::open(&app, &menu.window);
                    }
                    menu.hide();
                }
            ));
        }

        let keys = EventControllerKey::new();
        keys.set_propagation_phase(PropagationPhase::Capture);
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = menu)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, _| {
                let step = match key {
                    gdk::Key::Escape => {
                        menu.hide();
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::Left => -1,
                    gdk::Key::Right => 1,
                    gdk::Key::Up => -(COLUMNS as i32),
                    gdk::Key::Down => COLUMNS as i32,
                    _ => return glib::Propagation::Proceed,
                };
                menu.move_selection(step);
                glib::Propagation::Stop
            }
        ));
        self.window.add_controller(keys);

        let outside = GestureClick::new();
        outside.connect_pressed(glib::clone!(
            #[weak(rename_to = menu)]
            self,
            #[weak]
            backdrop,
            move |_, _, x, y| {
                let point = graphene::Point::new(x as f32, y as f32);
                let inside = menu
                    .panel
                    .compute_bounds(&backdrop)
                    .is_some_and(|bounds| bounds.contains_point(&point));
                if !inside && !menu.power.is_active() {
                    menu.hide();
                }
            }
        ));
        backdrop.add_controller(outside);
    }

    /// Calls `f` with whether the menu shows, whenever that changes.
    pub fn connect_visible(&self, f: impl Fn(bool) + 'static) {
        self.window
            .connect_visible_notify(move |window| f(window.is_visible()));
    }

    pub fn is_visible(&self) -> bool {
        self.window.is_visible()
    }

    pub fn show(&self) {
        self.apps.replace(apps::all());
        self.entry.set_text("");
        self.update();
        for (button, app) in &self.shortcuts {
            button.set_sensitive(DesktopAppInfo::new(app).is_some());
        }
        self.window.present();
        self.entry.grab_focus();
    }

    pub fn hide(&self) {
        self.power.popdown();
        self.window.set_visible(false);
    }

    /// Shows the pinned apps, or the apps matching what was typed with the best selected.
    fn update(&self) {
        let query = self.entry.text();
        let searching = !query.trim().is_empty();
        let shown = if searching {
            let mut found = apps::matching(&self.apps.borrow(), &query);
            found.truncate((COLUMNS * ROWS) as usize);
            found
        } else {
            self.pinned()
        };

        self.heading
            .set_text(if searching { "Results" } else { "Pinned" });
        self.grid.remove_all();
        for app in &shown {
            self.grid.append(&tile(app));
        }
        self.empty.set_visible(shown.is_empty());
        if searching {
            self.select(0);
        }
        self.shown.replace(shown);
    }

    fn pinned(&self) -> Vec<DesktopAppInfo> {
        self.pins.as_ref().map_or_else(Vec::new, |pins| {
            pins.strv(PINNED_KEY)
                .iter()
                .filter_map(|id| DesktopAppInfo::new(id))
                .collect()
        })
    }

    fn selected(&self) -> Option<i32> {
        self.grid
            .selected_children()
            .first()
            .map(|child| child.index())
    }

    fn select(&self, index: i32) {
        if let Some(child) = self.grid.child_at_index(index) {
            self.grid.select_child(&child);
        }
    }

    fn move_selection(&self, step: i32) {
        let count = self.shown.borrow().len() as i32;
        if count == 0 {
            return;
        }
        let next = self
            .selected()
            .map_or(0, |index| (index + step).clamp(0, count - 1));
        self.select(next);
    }

    fn open(&self, index: i32) {
        let Some(app) = usize::try_from(index)
            .ok()
            .and_then(|index| self.shown.borrow().get(index).cloned())
        else {
            return;
        };
        apps::open(&app, &self.window);
        self.hide();
    }
}

/// An app in the grid: its icon over its name.
fn tile(app: &DesktopAppInfo) -> GBox {
    let name = Label::builder()
        .label(app.display_name())
        .justify(gtk::Justification::Center)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .lines(2)
        .ellipsize(pango::EllipsizeMode::End)
        .max_width_chars(10)
        .build();
    name.add_css_class("start-tile-name");
    let tile = GBox::new(Orientation::Vertical, 6);
    tile.add_css_class("start-tile");
    tile.append(&kestrel_style::app_icon(app, ICON_SIZE));
    tile.append(&name);
    tile
}

/// The user's initial in a circle, then their name.
fn user_badge() -> GBox {
    let name = user_name();
    let initial: String = name.chars().take(1).flat_map(char::to_uppercase).collect();
    let avatar = Label::new(Some(&initial));
    avatar.add_css_class("start-avatar");
    avatar.set_valign(Align::Center);
    let label = Label::new(Some(&name));
    label.add_css_class("start-user");
    let badge = GBox::new(Orientation::Horizontal, 10);
    badge.append(&avatar);
    badge.append(&label);
    badge
}

/// The user's full name, or their login name when it is not set.
fn user_name() -> String {
    let real = glib::real_name().to_string_lossy().into_owned();
    if real.is_empty() || real == "Unknown" {
        glib::user_name().to_string_lossy().into_owned()
    } else {
        real
    }
}

fn start_settings() -> Option<gio::Settings> {
    gio::SettingsSchemaSource::default()?.lookup(SCHEMA, true)?;
    Some(gio::Settings::new(SCHEMA))
}
