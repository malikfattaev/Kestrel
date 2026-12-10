//! Apps in the middle of the taskbar: the pinned ones, then any other app with an open
//! window, as on Windows. Right-click lists the app's own actions, such as New Window, and
//! pins or unpins it; dragging a pinned app moves it among the pinned ones.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gio_unix::DesktopAppInfo;
use gtk::prelude::*;
use gtk::{
    Align, Box as GBox, Button, GestureClick, Orientation, PopoverMenu, PositionType, gdk, gio,
    glib,
};

use crate::windows::Windows;

const SCHEMA: &str = "org.kestrel.taskbar";
const PINNED_KEY: &str = "pinned-apps";
const ICON_SIZE: i32 = 30;
/// Space between app icons.
const SPACING: i32 = 4;
/// How long a launching app's mark may pulse while no window of it shows.
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(10);

struct Apps {
    reorder: kestrel_style::Reorder,
    settings: gio::Settings,
    windows: Option<Rc<Windows>>,
    buttons: RefCell<Vec<AppButton>>,
    /// What the buttons show: (desktop file id, pinned), to rebuild only on change.
    shown: RefCell<Vec<(String, bool)>>,
}

struct AppButton {
    app: DesktopAppInfo,
    button: Button,
    menu: PopoverMenu,
}

/// The apps box. Its state lives as long as the taskbar: the settings and window list
/// handlers keep it.
pub fn widget(windows: Option<Rc<Windows>>) -> gtk::Widget {
    let reorder = kestrel_style::Reorder::new(None, SPACING);
    let widget = reorder.clone().upcast();

    let Some(settings) = settings() else {
        eprintln!("kestrel-taskbar: schema {SCHEMA} is not installed, no apps to show");
        return widget;
    };
    let apps = Rc::new(Apps {
        reorder,
        settings,
        windows,
        buttons: RefCell::default(),
        shown: RefCell::default(),
    });
    apps.update();

    let weak = Rc::downgrade(&apps);
    apps.reorder.connect_reordered(move |order| {
        if let Some(apps) = weak.upgrade() {
            apps.save_order(order);
        }
    });
    let handler = Rc::clone(&apps);
    apps.settings
        .connect_changed(Some(PINNED_KEY), move |_, _| {
            // A menu item can change the pins; rebuild once its menu has closed.
            let apps = Rc::clone(&handler);
            glib::idle_add_local_once(move || apps.update());
        });
    if let Some(windows) = &apps.windows {
        let apps = Rc::clone(&apps);
        windows.connect_changed(move |_| apps.update());
    }
    widget
}

fn settings() -> Option<gio::Settings> {
    let source = gio::SettingsSchemaSource::default()?;
    source.lookup(SCHEMA, true)?;
    Some(gio::Settings::new(SCHEMA))
}

impl Apps {
    /// The apps to show: pinned ones first, then unpinned apps with an open window.
    fn list(&self) -> Vec<(DesktopAppInfo, bool)> {
        let mut list: Vec<(DesktopAppInfo, bool)> = self
            .settings
            .strv(PINNED_KEY)
            .iter()
            .filter_map(|id| DesktopAppInfo::new(id))
            .map(|app| (app, true))
            .collect();
        if let Some(windows) = &self.windows {
            for app_id in windows.app_ids() {
                if list.iter().any(|(app, _)| owns(app, &app_id)) {
                    continue;
                }
                if let Some(app) = app_for_window(&app_id) {
                    list.push((app, false));
                }
            }
        }
        list
    }

    /// Rebuilds the buttons when the apps changed, and marks the running ones.
    fn update(self: &Rc<Self>) {
        let list = self.list();
        let shown: Vec<(String, bool)> = list
            .iter()
            .map(|(app, pinned)| (app_id(app), *pinned))
            .collect();
        if *self.shown.borrow() != shown {
            // Apps still shown keep their buttons, so they glide to their new places.
            let mut old: Vec<((String, bool), AppButton)> = self
                .shown
                .take()
                .into_iter()
                .zip(self.buttons.take())
                .collect();
            let buttons: Vec<AppButton> = list
                .into_iter()
                .zip(&shown)
                .map(
                    |((app, pinned), key)| match old.iter().position(|(old, _)| old == key) {
                        Some(index) => old.remove(index).1,
                        None => self.button(app, pinned),
                    },
                )
                .collect();
            for (_, unused) in old {
                unused.menu.unparent();
            }
            let widgets: Vec<gtk::Widget> = buttons
                .iter()
                .map(|app| app.button.clone().upcast())
                .collect();
            let pinned = shown.iter().filter(|(_, pinned)| *pinned).count();
            self.reorder.set_items(&widgets, pinned);
            self.buttons.replace(buttons);
            self.shown.replace(shown);
        }

        let Some(windows) = &self.windows else {
            return;
        };
        for app in self.buttons.borrow().iter() {
            let owns = |window: &str| owns(&app.app, window);
            let running = windows.is_open(owns);
            set_class(&app.button, "running", running);
            if running {
                app.button.remove_css_class("launching");
            }
            set_class(&app.button, "active", windows.is_active(owns));
        }
        // Once the buttons have their places.
        let apps = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            let Some(apps) = apps.upgrade() else {
                return;
            };
            if let Some(windows) = &apps.windows {
                for app in apps.buttons.borrow().iter() {
                    windows.minimize_into(&app.button, |window| owns(&app.app, window));
                }
            }
        });
    }

    /// An app icon: switches to the app's window, minimizes it if already in front, or
    /// launches the app. A mark under the icon shows while the app is running.
    fn button(self: &Rc<Self>, app: DesktopAppInfo, pinned: bool) -> AppButton {
        let id = app_id(&app);
        let icon = kestrel_style::app_icon(&app, ICON_SIZE);

        let indicator = GBox::new(Orientation::Horizontal, 0);
        indicator.add_css_class("app-indicator");
        indicator.set_halign(Align::Center);

        let content = GBox::new(Orientation::Vertical, 2);
        content.append(&icon);
        content.append(&indicator);

        let button = Button::builder().child(&content).build();
        button.add_css_class("app-button");
        button.connect_clicked(glib::clone!(
            #[weak(rename_to = apps)]
            self,
            #[strong]
            app,
            move |button| apps.open(&app, button)
        ));

        let actions = gio::SimpleActionGroup::new();
        let launch = gio::SimpleAction::new("launch", Some(glib::VariantTy::STRING));
        launch.connect_activate(glib::clone!(
            #[strong]
            app,
            move |_, action| {
                if let Some(action) = action.and_then(|action| action.str()) {
                    app.launch_action(action, Some(&launch_context()));
                }
            }
        ));
        actions.add_action(&launch);
        let toggle = gio::SimpleAction::new("toggle-pin", None);
        toggle.connect_activate(glib::clone!(
            #[weak(rename_to = apps)]
            self,
            move |_, _| apps.toggle_pin(&id)
        ));
        actions.add_action(&toggle);
        button.insert_action_group("app", Some(&actions));

        // The app's own actions, such as New Window, then pinning.
        let model = gio::Menu::new();
        let app_actions = gio::Menu::new();
        for action in app.list_actions() {
            let item = gio::MenuItem::new(Some(&app.action_name(&action)), None);
            item.set_action_and_target_value(Some("app.launch"), Some(&action.to_variant()));
            app_actions.append_item(&item);
        }
        if app_actions.n_items() > 0 {
            model.append_section(None, &app_actions);
        }
        let label = if pinned {
            "Unpin from Taskbar"
        } else {
            "Pin to Taskbar"
        };
        let pinning = gio::Menu::new();
        pinning.append(Some(label), Some("app.toggle-pin"));
        model.append_section(None, &pinning);
        let menu = PopoverMenu::from_model(Some(&model));
        menu.set_parent(&button);
        menu.set_has_arrow(false);
        menu.set_position(PositionType::Top);
        crate::open_above_bar(&menu);

        let secondary = GestureClick::builder()
            .button(gdk::BUTTON_SECONDARY)
            .build();
        secondary.connect_pressed(glib::clone!(
            #[weak]
            menu,
            move |_, _, _, _| menu.popup()
        ));
        button.add_controller(secondary);

        AppButton { app, button, menu }
    }

    fn open(&self, app: &DesktopAppInfo, button: &Button) {
        if self
            .windows
            .as_ref()
            .is_some_and(|windows| windows.toggle(|window| owns(app, window)))
        {
            return;
        }
        if let Err(err) = app.launch(&[], Some(&launch_context())) {
            eprintln!("kestrel-taskbar: cannot launch {}: {err}", app_id(app));
            return;
        }
        // The app takes a moment to show a window; its mark pulses until then, like a
        // bouncing Dock icon.
        button.add_css_class("launching");
        glib::timeout_add_local_once(
            LAUNCH_TIMEOUT,
            glib::clone!(
                #[weak]
                button,
                move || button.remove_css_class("launching")
            ),
        );
    }

    /// Saves the pinned apps in the order the user dragged them into.
    fn save_order(&self, order: &[usize]) {
        let shown = self.shown.borrow();
        let pinned: Vec<&str> = order
            .iter()
            .filter_map(|&index| shown.get(index))
            .filter(|(_, pinned)| *pinned)
            .map(|(id, _)| id.as_str())
            .collect();
        if let Err(err) = self.settings.set_strv(PINNED_KEY, pinned.as_slice()) {
            eprintln!("kestrel-taskbar: cannot save pinned apps: {err}");
        }
    }

    fn toggle_pin(&self, id: &str) {
        let mut pinned: Vec<String> = self
            .settings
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
        if let Err(err) = self.settings.set_strv(PINNED_KEY, pinned.as_slice()) {
            eprintln!("kestrel-taskbar: cannot save pinned apps: {err}");
        }
    }
}

fn set_class(button: &Button, class: &str, on: bool) {
    if on {
        button.add_css_class(class);
    } else {
        button.remove_css_class(class);
    }
}

/// Tells the launched app which display to open on and gives it the activation token.
fn launch_context() -> gio::AppLaunchContext {
    gdk::Display::default().map_or_else(gio::AppLaunchContext::new, |display| {
        display.app_launch_context().upcast()
    })
}

fn app_id(app: &DesktopAppInfo) -> String {
    app.id().map(Into::into).unwrap_or_default()
}

/// Whether a window with this Wayland app id belongs to the app.
fn owns(app: &DesktopAppInfo, window_app_id: &str) -> bool {
    app_id(app).strip_suffix(".desktop") == Some(window_app_id)
        || app.startup_wm_class().as_deref() == Some(window_app_id)
}

/// The installed app a window belongs to.
fn app_for_window(window_app_id: &str) -> Option<DesktopAppInfo> {
    DesktopAppInfo::new(&format!("{window_app_id}.desktop")).or_else(|| {
        gio::AppInfo::all()
            .into_iter()
            .filter_map(|app| app.downcast::<DesktopAppInfo>().ok())
            .find(|app| owns(app, window_app_id))
    })
}
