//! Time and date at the right end of the taskbar; a calendar opens on click.

use gtk::prelude::*;
use gtk::{Align, ArrowType, Box as GBox, Calendar, Label, MenuButton, Orientation, Popover, glib};

pub fn widget() -> MenuButton {
    let time = Label::new(None);
    time.add_css_class("clock-time");
    let date = Label::new(None);
    date.add_css_class("clock-date");

    let content = GBox::new(Orientation::Vertical, 0);
    // The button is as tall as the taskbar; keep the two lines in its middle.
    content.set_valign(Align::Center);
    content.append(&time);
    content.append(&date);

    let calendar = Calendar::new();
    let popover = Popover::builder().child(&calendar).has_arrow(false).build();
    kestrel_style::fade_in(&popover);
    // Opening the calendar shows today, wherever it was left.
    popover.connect_show(glib::clone!(
        #[weak]
        calendar,
        move |_| {
            if let Ok(now) = glib::DateTime::now_local() {
                calendar.select_day(&now);
            }
        }
    ));

    let button = MenuButton::builder()
        .child(&content)
        .popover(&popover)
        .direction(ArrowType::Up)
        .build();
    button.add_css_class("tray-button");
    button.add_css_class("clock");

    let update = move || {
        let Ok(now) = glib::DateTime::now_local() else {
            return;
        };
        if let (Ok(t), Ok(d)) = (now.format("%H:%M"), now.format("%a %e %b")) {
            time.set_text(&t);
            // %e pads single-digit days with a space; collapse it.
            date.set_text(&d.split_whitespace().collect::<Vec<_>>().join(" "));
        }
    };
    update();
    glib::timeout_add_seconds_local(1, move || {
        update();
        glib::ControlFlow::Continue
    });
    button
}
