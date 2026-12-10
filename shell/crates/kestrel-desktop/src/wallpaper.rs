//! Full-screen wallpaper behind everything, following the standard GNOME background setting.

use gtk::prelude::*;
use gtk::{Application, ApplicationWindow, ContentFit, Picture, gio};
use gtk4_layer_shell::{Edge, Layer, LayerShell};

const SCHEMA: &str = "org.gnome.desktop.background";
const KEY: &str = "picture-uri";

pub fn window(app: &Application) -> ApplicationWindow {
    let picture = Picture::builder()
        .content_fit(ContentFit::Cover)
        .can_shrink(true)
        .build();

    gio::Settings::new(SCHEMA)
        .bind(KEY, &picture, "file")
        .mapping(|uri, _| {
            let uri = uri.str()?;
            Some(gio::File::for_uri(uri).to_value())
        })
        .get_only()
        .build();

    let window = ApplicationWindow::builder()
        .application(app)
        .child(&picture)
        .build();
    window.add_css_class("kestrel-wallpaper");
    window.init_layer_shell();
    window.set_layer(Layer::Background);
    // Cover the whole output, including the space reserved by the panel and the dock.
    window.set_exclusive_zone(-1);
    for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
        window.set_anchor(edge, true);
    }
    window
}
