//! Sound: icon reflects volume, popover with a slider and mute toggle (PipeWire via wpctl).

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{Box as GBox, Button, Label, Orientation, Popover, Scale, glib};

use crate::{icon_button, run};

const SINK: &str = "@DEFAULT_AUDIO_SINK@";

/// Current (volume 0.0..=1.0, muted), or None when there is no audio device.
fn read() -> Option<(f64, bool)> {
    // Output looks like "Volume: 0.45" or "Volume: 0.45 [MUTED]".
    let out = run("wpctl", &["get-volume", SINK])?;
    let volume = out.split_whitespace().nth(1)?.parse().ok()?;
    Some((volume, out.contains("MUTED")))
}

fn icon_for(volume: f64, muted: bool) -> &'static str {
    match () {
        _ if muted || volume <= 0.0 => "audio-volume-muted-symbolic",
        _ if volume < 0.34 => "audio-volume-low-symbolic",
        _ if volume < 0.67 => "audio-volume-medium-symbolic",
        _ => "audio-volume-high-symbolic",
    }
}

pub fn widget() -> gtk::MenuButton {
    let button = icon_button("audio-volume-muted-symbolic");

    let title = Label::builder().label("Sound").xalign(0.0).build();
    title.add_css_class("popover-title");

    let mute = Button::builder()
        .icon_name("audio-volume-high-symbolic")
        .build();
    mute.add_css_class("flat");
    let slider = Scale::with_range(Orientation::Horizontal, 0.0, 100.0, 1.0);
    slider.set_hexpand(true);
    slider.set_width_request(220);

    let row = GBox::new(Orientation::Horizontal, 6);
    row.append(&mute);
    row.append(&slider);

    let unavailable = Label::builder()
        .label("No audio device")
        .xalign(0.0)
        .build();
    unavailable.add_css_class("popover-dim");

    let content = GBox::new(Orientation::Vertical, 8);
    content.append(&title);
    content.append(&row);
    content.append(&unavailable);
    let popover = Popover::builder().child(&content).has_arrow(false).build();
    kestrel_style::fade_in(&popover);
    button.set_popover(Some(&popover));

    // Ignore slider signals while we update it from the system.
    let syncing = Rc::new(Cell::new(false));

    let refresh = {
        let (button, mute, slider, row, unavailable, syncing) = (
            button.clone(),
            mute.clone(),
            slider.clone(),
            row.clone(),
            unavailable.clone(),
            syncing.clone(),
        );
        move || {
            let state = read();
            row.set_visible(state.is_some());
            unavailable.set_visible(state.is_none());
            let Some((volume, muted)) = state else {
                button.set_icon_name("audio-volume-muted-symbolic");
                return;
            };
            let icon = icon_for(volume, muted);
            button.set_icon_name(icon);
            mute.set_icon_name(icon);
            button.set_tooltip_text(Some(&format!("Volume {}%", (volume * 100.0).round())));
            syncing.set(true);
            slider.set_value(volume * 100.0);
            syncing.set(false);
        }
    };

    slider.connect_value_changed({
        let (refresh, syncing) = (refresh.clone(), syncing.clone());
        move |s| {
            if syncing.get() {
                return;
            }
            let level = format!("{:.2}", s.value() / 100.0);
            run("wpctl", &["set-volume", SINK, &level]);
            refresh();
        }
    });
    mute.connect_clicked({
        let refresh = refresh.clone();
        move |_| {
            run("wpctl", &["set-mute", SINK, "toggle"]);
            refresh();
        }
    });
    popover.connect_show({
        let refresh = refresh.clone();
        move |_| refresh()
    });

    refresh();
    glib::timeout_add_seconds_local(3, move || {
        refresh();
        glib::ControlFlow::Continue
    });
    button
}
