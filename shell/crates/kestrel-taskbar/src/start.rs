//! The start button at the left end of the taskbar. It opens and closes the start menu,
//! which kestrel-launcher shows, and stays lit while the menu is open.

use std::cell::RefCell;

use gtk::prelude::*;
use gtk::{Button, Image, gio, glib};

const ICON: &str = "kestrel-start";
const ICON_SIZE: i32 = 24;
/// Where kestrel-launcher exports its actions, as every GApplication does.
const LAUNCHER: &str = "org.kestrel.Launcher";
const LAUNCHER_PATH: &str = "/org/kestrel/Launcher";
const ACTIONS_INTERFACE: &str = "org.gtk.Actions";
/// Its action that shows or hides the start menu; its state tells whether it shows.
const START_MENU: &str = "start-menu";

pub fn button() -> Button {
    let icon = Image::from_icon_name(ICON);
    icon.set_pixel_size(ICON_SIZE);
    let button = Button::builder().child(&icon).tooltip_text("Start").build();
    button.add_css_class("start");

    let bus = match gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) {
        Ok(bus) => bus,
        Err(err) => {
            eprintln!("kestrel-taskbar: no session bus, the start menu cannot open: {err}");
            return button;
        }
    };

    // The action's state changes arrive in the action group's Changed signal:
    // (removed, enabled changes, state changes, added).
    let subscription = bus.subscribe_to_signal(
        Some(LAUNCHER),
        Some(ACTIONS_INTERFACE),
        Some("Changed"),
        Some(LAUNCHER_PATH),
        None,
        gio::DBusSignalFlags::NONE,
        glib::clone!(
            #[weak]
            button,
            move |signal| {
                let open = signal.parameters.try_child_value(2).and_then(|states| {
                    glib::VariantDict::new(Some(&states))
                        .lookup::<bool>(START_MENU)
                        .ok()
                        .flatten()
                });
                match open {
                    Some(true) => button.add_css_class("open"),
                    Some(false) => button.remove_css_class("open"),
                    None => {}
                }
            }
        ),
    );
    // Followed for as long as the button lives.
    let subscription = RefCell::new(Some(subscription));
    button.connect_destroy(move |_| drop(subscription.take()));

    let launcher = gio::DBusActionGroup::get(&bus, Some(LAUNCHER), LAUNCHER_PATH);
    button.connect_clicked(move |_| launcher.activate_action(START_MENU, None));
    button
}
