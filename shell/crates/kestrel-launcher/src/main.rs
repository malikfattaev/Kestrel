//! Kestrel launcher: finds and opens apps. The session starts it hidden (`--background`),
//! and it has two faces: the search bar, which running `kestrel-launcher` (the Super key)
//! shows or hides, and the start menu, which the taskbar's start button toggles through
//! the `start-menu` action. Opening one closes the other.

mod apps;
mod bar;
mod pins;
mod power;
mod search;
mod start;

kestrel_style::link_layer_shell_first!();

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{Application, gio, glib};

use bar::SearchBar;
use start::StartMenu;

const APP_ID: &str = "org.kestrel.Launcher";
/// Shows or hides the start menu; its state tells whether the menu shows.
const START_MENU: &str = "start-menu";

fn main() -> glib::ExitCode {
    let app = Application::builder().application_id(APP_ID).build();
    app.add_main_option(
        "background",
        glib::Char::from(0),
        glib::OptionFlags::NONE,
        glib::OptionArg::None,
        "Start hidden, ready to show",
        None,
    );
    let background = Rc::new(Cell::new(false));
    app.connect_handle_local_options(glib::clone!(
        #[strong]
        background,
        move |_, options| {
            background.set(options.contains("background"));
            std::ops::ControlFlow::Continue(())
        }
    ));
    app.connect_startup(move |app| build(app, Rc::clone(&background)));
    app.run()
}

fn build(app: &Application, background: Rc<Cell<bool>>) {
    kestrel_style::load();
    let pins = pins::Pins::new();
    let bar = SearchBar::new(app, pins.clone());
    let start = StartMenu::new(app, pins);

    let start_menu = gio::SimpleAction::new_stateful(START_MENU, None, &false.to_variant());
    start_menu.connect_activate(glib::clone!(
        #[strong]
        bar,
        #[strong]
        start,
        move |_, _| {
            if start.is_visible() {
                start.hide();
            } else {
                bar.hide();
                start.show();
            }
        }
    ));
    start.connect_visible(glib::clone!(
        #[weak]
        start_menu,
        move |visible| start_menu.set_state(&visible.to_variant())
    ));
    app.add_action(&start_menu);

    app.connect_activate(move |_| {
        // Started by the session: stay hidden until asked.
        if background.replace(false) {
            return;
        }
        if bar.is_visible() {
            bar.hide();
        } else {
            start.hide();
            bar.show();
        }
    });
}
