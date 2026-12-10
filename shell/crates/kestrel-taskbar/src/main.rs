//! Kestrel taskbar: a floating bar along the bottom of the screen with the start button,
//! the apps, and system status.

mod apps;
mod clock;
mod network;
mod power;
mod sound;
mod start;
mod windows;

use gtk::prelude::*;
use gtk::{
    Application, ApplicationWindow, ArrowType, Box as GBox, CenterBox, MenuButton, Orientation,
    Popover, Widget, gdk, glib,
};
use gtk4_layer_shell::{Edge, Layer, LayerShell};

use windows::Windows;

/// Space between the taskbar and maximized windows above it.
const WINDOW_GAP: i32 = 3;
/// Space between the taskbar and the screen edges.
const SCREEN_MARGIN: i32 = 8;

fn main() -> glib::ExitCode {
    let app = Application::builder()
        .application_id("org.kestrel.Taskbar")
        .build();
    app.connect_activate(build);
    app.run()
}

fn build(app: &Application) {
    kestrel_style::load();

    let window = ApplicationWindow::builder().application(app).build();
    window.add_css_class("kestrel-taskbar");
    window.init_layer_shell();
    window.set_layer(Layer::Top);
    for edge in [Edge::Bottom, Edge::Left, Edge::Right] {
        window.set_anchor(edge, true);
    }
    window.auto_exclusive_zone_enable();

    let windows = Windows::connect();
    if windows.is_none() {
        eprintln!("kestrel-taskbar: no window list from the compositor, icons only launch apps");
    }

    let tray = GBox::new(Orientation::Horizontal, 2);
    tray.add_css_class("tray");
    tray.append(&network::widget());
    tray.append(&sound::widget());
    tray.append(&power::widget());
    tray.append(&clock::widget());

    let bar = CenterBox::new();
    bar.add_css_class("taskbar");
    // The window reserves its whole height, so the top margin is the gap to windows.
    bar.set_margin_top(WINDOW_GAP);
    bar.set_margin_bottom(SCREEN_MARGIN);
    bar.set_margin_start(SCREEN_MARGIN);
    bar.set_margin_end(SCREEN_MARGIN);
    bar.set_start_widget(Some(&start::button(windows.clone())));
    bar.set_center_widget(Some(&apps::widget(windows)));
    bar.set_end_widget(Some(&tray));

    window.set_child(Some(&bar));
    window.present();
}

/// A flat tray button showing a symbolic icon; its popover opens upwards.
pub(crate) fn icon_button(icon: &str) -> MenuButton {
    let button = MenuButton::builder()
        .icon_name(icon)
        .direction(ArrowType::Up)
        .build();
    button.add_css_class("tray-button");
    button
}

/// Opens the popover from the top of the taskbar rather than from its button, so every
/// popover keeps the same gap to the bar whatever the button's size.
pub(crate) fn open_above_bar(popover: &impl IsA<Popover>) {
    popover.upcast_ref::<Popover>().connect_show(|popover| {
        let Some(button) = popover.parent() else {
            return;
        };
        let bar = std::iter::successors(button.parent(), Widget::parent)
            .find(|widget| widget.has_css_class("taskbar"));
        if let Some(bar) = bar.and_then(|bar| bar.compute_bounds(&button)) {
            popover.set_pointing_to(Some(&gdk::Rectangle::new(
                0,
                bar.y() as i32,
                button.width(),
                bar.height() as i32,
            )));
        }
    });
}

/// Runs a command and returns its stdout, or None if it failed.
pub(crate) fn run(cmd: &str, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new(cmd).args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}
