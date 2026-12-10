//! The search bar in the middle of the screen, like Spotlight. Typing part of an app's
//! name lists it; Enter or a click opens it, right-click pins it to the start menu or the
//! taskbar. Escape or a click elsewhere hides the bar.

use std::cell::RefCell;
use std::rc::Rc;

use gio_unix::DesktopAppInfo;
use gtk::prelude::*;
use gtk::{
    Align, Application, ApplicationWindow, Box as GBox, Entry, EventControllerKey, GestureClick,
    Label, ListBox, Orientation, PopoverMenu, PropagationPhase, Separator, gdk, gio, glib,
    graphene, pango,
};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use crate::apps;
use crate::pins::Pins;

const MAX_RESULTS: usize = 7;
const ICON_SIZE: i32 = 32;
/// Space above the bar, as a share of the screen's height.
const TOP_SHARE: f64 = 0.22;

pub struct SearchBar {
    window: ApplicationWindow,
    panel: GBox,
    entry: Entry,
    separator: Separator,
    results: ListBox,
    menu: PopoverMenu,
    pins: Rc<Pins>,
    /// Every app that can be opened, read again each time the bar shows.
    apps: RefCell<Vec<DesktopAppInfo>>,
    /// The apps in the result rows, in order.
    shown: RefCell<Vec<DesktopAppInfo>>,
}

impl SearchBar {
    pub fn new(app: &Application, pins: Rc<Pins>) -> Rc<Self> {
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
        menu.set_parent(&results);
        menu.set_has_arrow(false);

        let bar = Rc::new(Self {
            window,
            panel,
            entry,
            separator,
            results,
            menu,
            pins,
            apps: RefCell::default(),
            shown: RefCell::default(),
        });
        bar.connect_signals(&backdrop);
        bar
    }

    fn connect_signals(self: &Rc<Self>, backdrop: &GBox) {
        self.entry.connect_changed(glib::clone!(
            #[weak(rename_to = bar)]
            self,
            move |_| bar.update_results()
        ));
        self.entry.connect_activate(glib::clone!(
            #[weak(rename_to = bar)]
            self,
            move |_| {
                if let Some(row) = bar.results.selected_row() {
                    bar.open(row.index());
                }
            }
        ));
        self.results.connect_row_activated(glib::clone!(
            #[weak(rename_to = bar)]
            self,
            move |_, row| bar.open(row.index())
        ));

        let keys = EventControllerKey::new();
        keys.set_propagation_phase(PropagationPhase::Capture);
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = bar)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, _| match key {
                gdk::Key::Escape => {
                    bar.hide();
                    glib::Propagation::Stop
                }
                gdk::Key::Down => {
                    bar.move_selection(1);
                    glib::Propagation::Stop
                }
                gdk::Key::Up => {
                    bar.move_selection(-1);
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        ));
        self.window.add_controller(keys);

        let outside = GestureClick::new();
        outside.connect_pressed(glib::clone!(
            #[weak(rename_to = bar)]
            self,
            #[weak]
            backdrop,
            move |_, _, x, y| {
                let point = graphene::Point::new(x as f32, y as f32);
                let inside = bar
                    .panel
                    .compute_bounds(&backdrop)
                    .is_some_and(|bounds| bounds.contains_point(&point));
                if !inside && !bar.menu.is_visible() {
                    bar.hide();
                }
            }
        ));
        backdrop.add_controller(outside);

        let secondary = GestureClick::builder()
            .button(gdk::BUTTON_SECONDARY)
            .build();
        secondary.connect_pressed(glib::clone!(
            #[weak(rename_to = bar)]
            self,
            move |_, _, x, y| bar.show_menu(x, y)
        ));
        self.results.add_controller(secondary);

        self.window
            .insert_action_group("pins", Some(&self.pins.actions()));
    }

    pub fn is_visible(&self) -> bool {
        self.window.is_visible()
    }

    pub fn show(&self) {
        self.apps.replace(apps::all());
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

    pub fn hide(&self) {
        self.menu.popdown();
        self.window.set_visible(false);
    }

    /// Lists the apps matching what was typed, best first, and selects the first.
    fn update_results(&self) {
        while let Some(row) = self.results.row_at_index(0) {
            self.results.remove(&row);
        }
        let mut shown = apps::matching(&self.apps.borrow(), &self.entry.text());
        shown.truncate(MAX_RESULTS);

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
        apps::open(&app, &self.window);
        self.hide();
    }

    /// The menu of the result row under the pointer: pins or unpins its app.
    fn show_menu(&self, x: f64, y: f64) {
        let Some(row) = self.results.row_at_y(y as i32) else {
            return;
        };
        let Some(app) = self.shown.borrow().get(row.index() as usize).cloned() else {
            return;
        };
        self.results.select_row(Some(&row));
        self.menu
            .set_menu_model(Some(&self.pins.menu(&apps::id(&app))));
        self.menu
            .set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        self.menu.popup();
    }
}

fn result_row(app: &DesktopAppInfo) -> GBox {
    let icon = kestrel_style::app_icon(app, ICON_SIZE);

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
