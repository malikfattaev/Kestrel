//! Kestrel top panel: brand, clock, and system status (network, sound, power).

mod clock;
mod network;
mod power;
mod sound;

use gtk::prelude::*;
use gtk::{
    Application, ApplicationWindow, Box as GBox, Button, CenterBox, Label, Orientation, glib,
};
use gtk4_layer_shell::{Edge, Layer, LayerShell};

fn main() -> glib::ExitCode {
    let app = Application::builder()
        .application_id("org.kestrel.Panel")
        .build();
    app.connect_activate(build);
    app.run()
}

fn build(app: &Application) {
    kestrel_style::load();

    let window = ApplicationWindow::builder().application(app).build();
    window.add_css_class("kestrel-panel");
    window.init_layer_shell();
    window.set_layer(Layer::Top);
    for edge in [Edge::Top, Edge::Left, Edge::Right] {
        window.set_anchor(edge, true);
    }
    window.auto_exclusive_zone_enable();

    let status = GBox::new(Orientation::Horizontal, 2);
    status.add_css_class("status");
    status.append(&network::widget());
    status.append(&sound::widget());
    status.append(&power::widget());

    let bar = CenterBox::new();
    bar.add_css_class("bar");
    bar.set_start_widget(Some(&brand()));
    bar.set_center_widget(Some(&clock::widget()));
    bar.set_end_widget(Some(&status));

    window.set_child(Some(&bar));
    window.present();
}

/// The Kestrel button on the left. Will open the launcher.
fn brand() -> Button {
    let button = Button::builder()
        .child(&Label::new(Some("Kestrel")))
        .build();
    button.add_css_class("brand");
    button
}

/// A flat panel button showing a symbolic icon.
pub(crate) fn icon_button(icon: &str) -> gtk::MenuButton {
    let button = gtk::MenuButton::builder().icon_name(icon).build();
    button.add_css_class("status-button");
    button
}

/// Runs a command and returns its stdout, or None if it failed.
pub(crate) fn run(cmd: &str, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new(cmd).args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}
