//! About Kestrel: the logo, the system version and this computer's details, like
//! "About This Mac".

mod info;

use adw::prelude::*;
use gtk::{Align, Box as GBox, Image, Label, Orientation, glib};

const APP_ID: &str = "org.kestrel.About";
const LOGO: &str = "kestrel";
const LOGO_SIZE: i32 = 96;
const WIDTH: i32 = 400;

fn main() -> glib::ExitCode {
    let app = adw::Application::builder().application_id(APP_ID).build();
    app.connect_activate(|app| {
        // A second launch brings the open window forward.
        if let Some(window) = app.active_window() {
            window.present();
            return;
        }
        build(app).present();
    });
    app.run()
}

fn build(app: &adw::Application) -> adw::ApplicationWindow {
    let logo = Image::from_icon_name(LOGO);
    logo.set_pixel_size(LOGO_SIZE);
    let name = Label::new(Some("Kestrel"));
    name.add_css_class("title-1");
    let version = Label::new(Some(&format!("Version {}", env!("CARGO_PKG_VERSION"))));
    version.add_css_class("dim-label");

    let details = gtk::ListBox::new();
    details.add_css_class("boxed-list");
    details.set_selection_mode(gtk::SelectionMode::None);
    details.set_margin_top(18);
    for (title, value) in info::details() {
        let value = Label::builder()
            .label(value)
            .selectable(true)
            .xalign(1.0)
            .build();
        value.add_css_class("dim-label");
        let row = adw::ActionRow::builder().title(title).build();
        row.add_suffix(&value);
        details.append(&row);
    }

    let content = GBox::new(Orientation::Vertical, 6);
    content.set_margin_start(24);
    content.set_margin_end(24);
    content.set_margin_bottom(24);
    content.set_valign(Align::Start);
    content.append(&logo);
    content.append(&name);
    content.append(&version);
    content.append(&details);

    let header = adw::HeaderBar::new();
    header.set_show_title(false);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.set_content(Some(&content));

    adw::ApplicationWindow::builder()
        .application(app)
        .title("About Kestrel")
        .content(&view)
        .default_width(WIDTH)
        .resizable(false)
        .build()
}
