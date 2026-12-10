//! Live clock in the middle of the panel, e.g. "Thu 10 Dec   01:20".

use gtk::prelude::*;
use gtk::{Label, glib};

pub fn widget() -> Label {
    let label = Label::new(None);
    label.add_css_class("clock");

    let update = {
        let label = label.clone();
        move || {
            let Ok(now) = glib::DateTime::now_local() else {
                return;
            };
            let (Ok(date), Ok(time)) = (now.format("%a %e %b"), now.format("%H:%M")) else {
                return;
            };
            // %e pads single-digit days with a space; collapse it.
            let date = date.split_whitespace().collect::<Vec<_>>().join(" ");
            label.set_text(&format!("{date}   {time}"));
        }
    };
    update();
    glib::timeout_add_seconds_local(1, move || {
        update();
        glib::ControlFlow::Continue
    });
    label
}
