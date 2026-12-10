//! Full-screen wallpaper behind everything, following the standard GNOME background setting.

use gtk::prelude::*;
use gtk::{Application, ApplicationWindow, ContentFit, Picture, gdk, gio, glib};
use gtk4_layer_shell::{Edge, Layer, LayerShell};

use kestrel_style::wallpaper::{KEY, SCHEMA};

pub fn window(app: &Application) -> ApplicationWindow {
    let picture = Picture::builder()
        .content_fit(ContentFit::Cover)
        .can_shrink(true)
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

    let settings = gio::Settings::new(SCHEMA);
    settings.connect_changed(
        Some(KEY),
        glib::clone!(
            #[weak]
            picture,
            move |settings, _| load(&picture, settings)
        ),
    );
    // The screen is known once the window shows; reload when its size or scale changes.
    window.connect_map(glib::clone!(
        #[weak]
        picture,
        move |_| {
            load(&picture, &settings);
            if let Some(monitor) = monitor(&picture) {
                let reload = glib::clone!(
                    #[weak]
                    picture,
                    #[strong]
                    settings,
                    move |_: &gdk::Monitor| load(&picture, &settings)
                );
                monitor.connect_geometry_notify(reload.clone());
                monitor.connect_scale_notify(reload);
            }
        }
    ));
    window
}

fn monitor(widget: &impl IsA<gtk::Widget>) -> Option<gdk::Monitor> {
    let surface = widget.native()?.surface()?;
    WidgetExt::display(widget).monitor_at_surface(&surface)
}

/// Shows the wallpaper from the settings, decoded for the screen the picture is on.
fn load(picture: &Picture, settings: &gio::Settings) {
    if let Some(texture) =
        monitor(picture).and_then(|monitor| kestrel_style::wallpaper::texture(settings, &monitor))
    {
        picture.set_paintable(Some(&texture));
    }
}
