//! Shared look and feel for every Kestrel shell component.

use gtk::gdk::Display;
use gtk::CssProvider;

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
