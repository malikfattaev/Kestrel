//! The power button in the start menu: lock, sleep, log out, restart, shut down.

use std::ffi::OsStr;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{ArrowType, Box as GBox, Button, Image, Label, MenuButton, Orientation, Popover, gio};

const CHOICES: [(&str, &str, &[&str]); 5] = [
    ("Lock", "system-lock-screen-symbolic", &["kestrel-lock"]),
    (
        "Sleep",
        "weather-clear-night-symbolic",
        &["systemctl", "suspend"],
    ),
    (
        "Log Out",
        "system-log-out-symbolic",
        &["pkill", "-x", "wayfire"],
    ),
    (
        "Restart",
        "system-reboot-symbolic",
        &["systemctl", "reboot"],
    ),
    (
        "Shut Down",
        "system-shutdown-symbolic",
        &["systemctl", "poweroff"],
    ),
];

/// The button and its menu; `chosen` runs once a choice is made.
pub fn button(chosen: impl Fn() + 'static) -> MenuButton {
    let content = GBox::new(Orientation::Vertical, 2);
    let popover = Popover::builder().child(&content).has_arrow(false).build();
    let chosen = Rc::new(chosen);

    for (i, (label, icon, command)) in CHOICES.into_iter().enumerate() {
        // Staying in the session, leaving it, turning the computer off.
        if i == 2 || i == 3 {
            content.append(&gtk::Separator::new(Orientation::Horizontal));
        }
        let row = GBox::new(Orientation::Horizontal, 10);
        row.append(&Image::from_icon_name(icon));
        row.append(&Label::new(Some(label)));
        let item = Button::builder().child(&row).build();
        item.add_css_class("menu-item");
        let (popover, chosen) = (popover.clone(), Rc::clone(&chosen));
        item.connect_clicked(move |_| {
            popover.popdown();
            chosen();
            let argv: Vec<&OsStr> = command.iter().map(OsStr::new).collect();
            if let Err(err) = gio::Subprocess::newv(&argv, gio::SubprocessFlags::NONE) {
                eprintln!("kestrel-launcher: cannot {}: {err}", label.to_lowercase());
            }
        });
        content.append(&item);
    }

    let button = MenuButton::builder()
        .icon_name("system-shutdown-symbolic")
        .direction(ArrowType::Up)
        .popover(&popover)
        .build();
    button.add_css_class("start-action");
    button
}
