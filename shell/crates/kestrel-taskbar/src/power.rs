//! Power menu: log out, restart, shut down.

use gtk::prelude::*;
use gtk::{Box as GBox, Button, Orientation, Popover, Separator};

use crate::{icon_button, run};

pub fn widget() -> gtk::MenuButton {
    let button = icon_button("system-shutdown-symbolic");
    button.set_tooltip_text(Some("Power"));

    let content = GBox::new(Orientation::Vertical, 2);
    let popover = Popover::builder().child(&content).has_arrow(false).build();
    kestrel_style::fade_in(&popover);

    let entries: [(&str, &str, fn()); 3] = [
        ("Log Out", "system-log-out-symbolic", || {
            run("pkill", &["-x", "wayfire"]);
        }),
        ("Restart", "system-reboot-symbolic", || {
            run("systemctl", &["reboot"]);
        }),
        ("Shut Down", "system-shutdown-symbolic", || {
            run("systemctl", &["poweroff"]);
        }),
    ];
    for (i, (label, icon, action)) in entries.into_iter().enumerate() {
        if i == 1 {
            content.append(&Separator::new(Orientation::Horizontal));
        }
        let row = GBox::new(Orientation::Horizontal, 10);
        row.append(&gtk::Image::from_icon_name(icon));
        row.append(&gtk::Label::new(Some(label)));
        let item = Button::builder().child(&row).build();
        item.add_css_class("menu-item");
        let popover = popover.clone();
        item.connect_clicked(move |_| {
            popover.popdown();
            action();
        });
        content.append(&item);
    }

    button.set_popover(Some(&popover));
    button
}
