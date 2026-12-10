//! The start menu, above the start button: a search field, the apps pinned to the menu,
//! and along the bottom About, Settings and the power menu. Typing searches every app;
//! the arrow keys move through the grid and Enter opens the selected app. Pinned apps can
//! be dragged into a new order, and right-click pins or unpins an app, as on Windows.
//! Escape, a click elsewhere or opening something closes the menu.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gio_unix::DesktopAppInfo;
use gtk::prelude::*;
use gtk::{
    Align, Application, ApplicationWindow, Box as GBox, Button, Entry, EventControllerKey,
    GestureClick, Label, MenuButton, Orientation, PopoverMenu, PropagationPhase, gdk, gio, glib,
    graphene, pango,
};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use kestrel_style::{Reorder, TASKBAR_MARGIN, TASKBAR_WINDOW_GAP};

use crate::pins::{Pins, Place};
use crate::{apps, power};

/// The round buttons beside the power button: their icon and the app each one opens.
const SHORTCUTS: [(&str, &str); 2] = [
    ("help-about-symbolic", "org.kestrel.About.desktop"),
    ("emblem-system-symbolic", "org.kestrel.Settings.desktop"),
];
const COLUMNS: u32 = 5;
const ROWS: u32 = 2;
const ICON_SIZE: i32 = 40;
const TILE_SPACING: i32 = 4;

pub struct StartMenu {
    window: ApplicationWindow,
    panel: GBox,
    entry: Entry,
    heading: Label,
    grid: Reorder,
    /// The menu of a tile: pins or unpins its app.
    tile_menu: PopoverMenu,
    empty: Label,
    /// The footer buttons that open an app, with that app's desktop id.
    shortcuts: Vec<(Button, &'static str)>,
    power: MenuButton,
    pins: Rc<Pins>,
    /// Every app that can be opened, read again each time the menu shows.
    apps: RefCell<Vec<DesktopAppInfo>>,
    /// The apps in the grid, in the order they were given to it.
    listed: RefCell<Vec<DesktopAppInfo>>,
    /// The apps in the grid in the order shown, and the one selected with the keyboard.
    shown: RefCell<Vec<DesktopAppInfo>>,
    selected: Cell<Option<usize>>,
}

impl StartMenu {
    pub fn new(app: &Application, pins: Rc<Pins>) -> Rc<Self> {
        let entry = Entry::builder()
            .placeholder_text("Search apps")
            .primary_icon_name("system-search-symbolic")
            .build();
        let heading = Label::builder().xalign(0.0).build();
        heading.add_css_class("start-heading");
        let grid = Reorder::new(Some(COLUMNS as usize), TILE_SPACING);
        grid.set_halign(Align::Start);
        grid.set_valign(Align::Start);
        let tile_menu = PopoverMenu::from_model(None::<&gio::MenuModel>);
        tile_menu.set_parent(&grid);
        tile_menu.set_has_arrow(false);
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
                tile_menu,
                empty,
                shortcuts,
                power,
                pins,
                apps: RefCell::default(),
                listed: RefCell::default(),
                shown: RefCell::default(),
                selected: Cell::default(),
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
                let app = menu
                    .selected
                    .get()
                    .and_then(|index| menu.shown.borrow().get(index).cloned());
                if let Some(app) = app {
                    menu.open(&app);
                }
            }
        ));
        self.grid.connect_reordered(glib::clone!(
            #[weak(rename_to = menu)]
            self,
            move |order| menu.save_order(order)
        ));
        // Pinning or unpinning from a tile's menu shows at once.
        self.pins.connect_changed(
            Place::Start,
            glib::clone!(
                #[weak(rename_to = menu)]
                self,
                move || {
                    let ids: Vec<String> = menu.shown.borrow().iter().map(apps::id).collect();
                    if !menu.searching() && ids != menu.pins.ids(Place::Start) {
                        menu.update();
                    }
                }
            ),
        );
        self.window
            .insert_action_group("pins", Some(&self.pins.actions()));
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
                if !inside && !menu.power.is_active() && !menu.tile_menu.is_visible() {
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

    pub fn show(self: &Rc<Self>) {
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
        self.tile_menu.popdown();
        self.window.set_visible(false);
    }

    fn searching(&self) -> bool {
        !self.entry.text().trim().is_empty()
    }

    /// Shows the pinned apps, or the apps matching what was typed with the best selected.
    fn update(self: &Rc<Self>) {
        let searching = self.searching();
        let shown: Vec<DesktopAppInfo> = if searching {
            let mut found = apps::matching(&self.apps.borrow(), &self.entry.text());
            found.truncate((COLUMNS * ROWS) as usize);
            found
        } else {
            self.pins
                .ids(Place::Start)
                .iter()
                .filter_map(|id| DesktopAppInfo::new(id))
                .collect()
        };

        self.heading
            .set_text(if searching { "Results" } else { "Pinned" });
        let tiles: Vec<gtk::Widget> = shown.iter().map(|app| self.tile(app).upcast()).collect();
        // Search results keep their order; pinned apps can be dragged.
        let movable = if searching { 0 } else { tiles.len() };
        self.grid.set_items(&tiles, movable);
        self.empty.set_visible(shown.is_empty());
        self.listed.replace(shown.clone());
        self.shown.replace(shown);
        self.select(searching.then_some(0));
    }

    /// An app in the grid, its icon over its name: a click opens it, right-click shows
    /// its pin menu.
    fn tile(self: &Rc<Self>, app: &DesktopAppInfo) -> Button {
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
        let content = GBox::new(Orientation::Vertical, 6);
        content.append(&kestrel_style::app_icon(app, ICON_SIZE));
        content.append(&name);

        let tile = Button::builder().child(&content).build();
        tile.add_css_class("start-tile");
        tile.connect_clicked(glib::clone!(
            #[weak(rename_to = menu)]
            self,
            #[strong]
            app,
            move |_| menu.open(&app)
        ));
        let secondary = GestureClick::builder()
            .button(gdk::BUTTON_SECONDARY)
            .build();
        secondary.connect_pressed(glib::clone!(
            #[weak(rename_to = menu)]
            self,
            #[weak]
            tile,
            #[strong]
            app,
            move |_, _, _, _| menu.show_tile_menu(&tile, &app)
        ));
        tile.add_controller(secondary);
        tile
    }

    fn show_tile_menu(&self, tile: &Button, app: &DesktopAppInfo) {
        let Some(bounds) = tile.compute_bounds(&self.grid) else {
            return;
        };
        self.tile_menu
            .set_menu_model(Some(&self.pins.menu(&apps::id(app))));
        self.tile_menu.set_pointing_to(Some(&gdk::Rectangle::new(
            bounds.x() as i32,
            bounds.y() as i32,
            bounds.width() as i32,
            bounds.height() as i32,
        )));
        self.tile_menu.popup();
    }

    /// Keeps the order the pinned apps were dragged into.
    fn save_order(&self, order: &[usize]) {
        let listed = self.listed.borrow();
        let shown: Vec<DesktopAppInfo> = order
            .iter()
            .filter_map(|&index| listed.get(index).cloned())
            .collect();
        let ids: Vec<String> = shown.iter().map(apps::id).collect();
        self.shown.replace(shown);
        self.select(None);
        self.pins.set(Place::Start, &ids);
    }

    /// Marks the tile at `index` in the order shown, or none.
    fn select(&self, index: Option<usize>) {
        for (i, tile) in self.grid.widgets().iter().enumerate() {
            if Some(i) == index {
                tile.add_css_class("selected");
            } else {
                tile.remove_css_class("selected");
            }
        }
        self.selected.set(index);
    }

    fn move_selection(&self, step: i32) {
        let count = self.shown.borrow().len() as i32;
        if count == 0 {
            return;
        }
        let next = self
            .selected
            .get()
            .map_or(0, |index| (index as i32 + step).clamp(0, count - 1));
        self.select(Some(next as usize));
    }

    fn open(&self, app: &DesktopAppInfo) {
        apps::open(app, &self.window);
        self.hide();
    }
}
