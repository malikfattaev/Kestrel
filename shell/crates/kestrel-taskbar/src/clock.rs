//! Time and date at the right end of the taskbar; a calendar opens on click.

use gtk::prelude::*;
use gtk::{
    Align, ArrowType, Box as GBox, Button, Calendar, Label, MenuButton, Orientation, Popover, glib,
};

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

    let popover = Popover::builder()
        .child(&calendar())
        .has_arrow(false)
        .build();
    popover.add_css_class("calendar-popover");
    crate::open_above_bar(&popover);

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

/// The month shown with "December 2026" and arrows to step through months, like macOS.
/// It opens on today every time.
fn calendar() -> GBox {
    let calendar = Calendar::builder().show_heading(false).build();
    let title = Label::builder().xalign(0.0).hexpand(true).build();
    title.add_css_class("calendar-title");

    let step = |icon: &str, tooltip: &str, months: i32| {
        let button = Button::builder()
            .icon_name(icon)
            .tooltip_text(tooltip)
            .build();
        button.add_css_class("calendar-step");
        button.connect_clicked(glib::clone!(
            #[weak]
            calendar,
            move |_| {
                let month = calendar.year() * 12 + calendar.month() + months;
                calendar.set_year(month.div_euclid(12));
                calendar.set_month(month.rem_euclid(12));
            }
        ));
        button
    };

    let header = GBox::new(Orientation::Horizontal, 2);
    header.add_css_class("calendar-header");
    header.append(&title);
    header.append(&step("kestrel-chevron-left-symbolic", "Previous Month", -1));
    header.append(&step("kestrel-chevron-right-symbolic", "Next Month", 1));

    let update_title = glib::clone!(
        #[weak]
        title,
        move |calendar: &Calendar| {
            let first =
                glib::DateTime::from_local(calendar.year(), calendar.month() + 1, 1, 0, 0, 0.0);
            if let Ok(text) = first.and_then(|first| first.format("%B %Y")) {
                title.set_text(&text);
            }
        }
    );
    update_title(&calendar);
    calendar.connect_month_notify(update_title.clone());
    calendar.connect_year_notify(update_title);

    let content = GBox::new(Orientation::Vertical, 6);
    content.append(&header);
    content.append(&calendar);
    // Opening the calendar shows today, wherever it was left.
    content.connect_map(glib::clone!(
        #[weak]
        calendar,
        move |_| {
            if let Ok(now) = glib::DateTime::now_local() {
                calendar.select_day(&now);
                calendar.set_year(now.year());
                calendar.set_month(now.month() - 1);
            }
        }
    ));
    content
}
