//! Shared look and feel for every Kestrel shell component.

use std::cell::Cell;

use gtk::gdk::Display;
use gtk::prelude::*;
use gtk::{CssProvider, Popover, glib};

/// How long menus and popovers take to fade in.
const FADE_IN_MS: f64 = 120.0;

const CSS: &str = include_str!("style.css");

/// Installs the Kestrel stylesheet for the whole process.
pub fn load() {
    let provider = CssProvider::new();
    provider.load_from_string(CSS);
    if let Some(display) = Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}

/// Fades the popover in each time it opens. (A CSS animation would play only once.)
pub fn fade_in(popover: &impl IsA<Popover>) {
    popover.upcast_ref::<Popover>().connect_show(|popover| {
        popover.set_opacity(0.0);
        let started = Cell::new(None);
        popover.add_tick_callback(move |popover, clock| {
            let now = clock.frame_time() as f64 / 1000.0;
            let start = started.get().unwrap_or(now);
            started.set(Some(start));
            let t: f64 = ((now - start) / FADE_IN_MS).min(1.0);
            // Ease out: quick to appear, gentle at the end.
            popover.set_opacity(1.0 - (1.0 - t).powi(2));
            if t < 1.0 {
                glib::ControlFlow::Continue
            } else {
                glib::ControlFlow::Break
            }
        });
    });
}
