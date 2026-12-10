//! Full-screen wallpaper behind everything, following the standard GNOME background setting.
//! The picture is decoded at the screen's size: a 4K wallpaper on a 1080p screen would
//! otherwise hold four times the memory it shows.

use std::path::Path;

use gtk::gdk_pixbuf::Pixbuf;
use gtk::prelude::*;
use gtk::{Application, ApplicationWindow, ContentFit, Picture, gdk, gio, glib};
use gtk4_layer_shell::{Edge, Layer, LayerShell};

const SCHEMA: &str = "org.gnome.desktop.background";
const KEY: &str = "picture-uri";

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
    let Some(monitor) = monitor(picture) else {
        return;
    };
    let Some(path) = gio::File::for_uri(&settings.string(KEY)).path() else {
        return;
    };
    let geometry = monitor.geometry();
    let width = (f64::from(geometry.width()) * monitor.scale()).round() as i32;
    let height = (f64::from(geometry.height()) * monitor.scale()).round() as i32;
    match decode(&path, width, height) {
        Ok(texture) => picture.set_paintable(Some(&texture)),
        Err(err) => eprintln!("kestrel-desktop: cannot load {}: {err}", path.display()),
    }
}

/// The image at `path`, scaled down to just cover `width` × `height` pixels.
fn decode(path: &Path, width: i32, height: i32) -> Result<gdk::Texture, glib::Error> {
    let (_, image_width, image_height) = Pixbuf::file_info(path).ok_or_else(|| {
        glib::Error::new(glib::FileError::Inval, "not an image the system can read")
    })?;
    let scale = (f64::from(width) / f64::from(image_width))
        .max(f64::from(height) / f64::from(image_height))
        .min(1.0);
    let pixbuf = Pixbuf::from_file_at_scale(
        path,
        (f64::from(image_width) * scale).ceil() as i32,
        (f64::from(image_height) * scale).ceil() as i32,
        false,
    )?;
    Ok(gdk::Texture::for_pixbuf(&pixbuf))
}
