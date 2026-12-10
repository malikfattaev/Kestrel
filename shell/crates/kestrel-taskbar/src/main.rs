//! Kestrel taskbar: a floating bar along the bottom of the screen with the start button,
//! the apps, and system status. It shows the apps' notifications too.

mod apps;
mod clock;
mod keyboard;
mod network;
mod notifications;
mod sound;
mod start;
mod windows;

kestrel_style::link_layer_shell_first!();

use gtk::prelude::*;
use gtk::{
    Application, ApplicationWindow, ArrowType, Box as GBox, CenterBox, MenuButton, Orientation,
    Popover, Widget, gdk, glib,
};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use kestrel_style::{TASKBAR_MARGIN, TASKBAR_WINDOW_GAP};

use windows::Windows;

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
    if let Some(keyboard) = keyboard::widget() {
        tray.append(&keyboard);
    }
    tray.append(&network::widget());
    tray.append(&sound::widget());
    tray.append(&clock::widget());

    let bar = CenterBox::new();
    bar.add_css_class("taskbar");
    // The window reserves its whole height, so the top margin is the gap to windows.
    bar.set_margin_top(TASKBAR_WINDOW_GAP);
    bar.set_margin_bottom(TASKBAR_MARGIN);
    bar.set_margin_start(TASKBAR_MARGIN);
    bar.set_margin_end(TASKBAR_MARGIN);
    bar.set_start_widget(Some(&start::button(&window)));
    bar.set_center_widget(Some(&apps::widget(windows)));
    bar.set_end_widget(Some(&tray));

    window.set_child(Some(&bar));
    window.present();

    notifications::serve(app);
}

/// A flat tray button showing a symbolic icon; its popover opens upwards.
pub(crate) fn icon_button(icon: &str) -> MenuButton {
    let button = MenuButton::builder()
        .icon_name(icon)
        .direction(ArrowType::Up)
        // Kept square, so the hover mark is a circle rather than a bar-tall pill.
        .valign(gtk::Align::Center)
        .build();
    button.add_css_class("tray-button");
    button
}

/// Sets up a popover of the taskbar. It opens from the top of the bar rather than from its
/// button, so every popover keeps the same gap to the bar whatever the button's size. And
/// the taskbar, which otherwise leaves the keyboard to the apps, takes it while the popover
/// shows, so Escape closes it.
pub(crate) fn bar_popover(popover: &impl IsA<Popover>) {
    let popover = popover.upcast_ref::<Popover>();
    popover.connect_show(|popover| {
        set_keyboard(popover, KeyboardMode::Exclusive);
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
    popover.connect_closed(|popover| set_keyboard(popover, KeyboardMode::None));
}

fn set_keyboard(popover: &Popover, mode: KeyboardMode) {
    if let Some(taskbar) = popover.root().and_downcast::<gtk::Window>() {
        taskbar.set_keyboard_mode(mode);
    }
}

/// Runs a command and returns its stdout, or None if it failed.
pub(crate) fn run(cmd: &str, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new(cmd).args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}
