//! The lock screen: on every display the wallpaper, the time and date, and a field for the
//! password. A display plugged in while locked gets its own.

use std::io::Write;
use std::process::ExitCode;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{
    Align, Application, ApplicationWindow, Box as GBox, ContentFit, Label, Orientation, Overlay,
    PasswordEntry, Picture, gdk, gio, glib,
};
use gtk4_session_lock::Instance;
use kestrel_wayfire::Ipc;
use serde_json::json;

/// How long a refused password shakes the field.
const SHAKE: Duration = Duration::from_millis(400);

pub fn run() -> ExitCode {
    let app = Application::builder()
        .application_id("org.kestrel.Lock")
        .build();
    app.connect_activate(lock);
    // Its own arguments are not the application's.
    if app.run_with_args::<&str>(&[]) == glib::ExitCode::SUCCESS {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn lock(app: &Application) {
    // Asked to lock again while locked.
    if !app.windows().is_empty() {
        return;
    }
    if !gtk4_session_lock::is_supported() {
        eprintln!("kestrel-lock: the compositor cannot lock the session");
        return;
    }
    kestrel_style::load();

    let lock = Instance::new();
    // A password is typed in the layout the session starts with, whatever was in use,
    // and that one comes back once unlocked.
    let layout = first_layout();
    lock.connect_unlocked(move |_| {
        if let Some(layout) = layout {
            set_layout(layout);
        }
    });
    lock.connect_locked(|_| {
        // Tells the `kestrel-lock` that started this.
        let mut output = std::io::stdout();
        let _ = output.write_all(b"\n").and_then(|()| output.flush());
    });
    lock.connect_failed(glib::clone!(
        #[weak]
        app,
        move |_| {
            eprintln!("kestrel-lock: the compositor did not lock the session");
            app.quit();
        }
    ));
    // Every display there is, and every one plugged in later.
    lock.connect_monitor(glib::clone!(
        #[weak]
        app,
        move |lock, monitor| {
            let window = screen(&app, lock, monitor);
            lock.assign_window_to_monitor(&window, monitor);
            window.present();
        }
    ));
    if lock.lock() {
        // It runs for as long as the session is locked, with or without a display to
        // show on: quitting is what ends it.
        std::mem::forget(app.hold());
    }
}

fn screen(app: &Application, lock: &Instance, monitor: &gdk::Monitor) -> ApplicationWindow {
    let wallpaper = Picture::builder()
        .content_fit(ContentFit::Cover)
        .can_shrink(true)
        .build();
    let settings = gio::Settings::new(kestrel_style::wallpaper::SCHEMA);
    wallpaper.set_paintable(kestrel_style::wallpaper::texture(&settings, monitor).as_ref());

    let time = Label::new(None);
    time.add_css_class("lock-time");
    let date = Label::new(None);
    date.add_css_class("lock-date");
    let clock = GBox::new(Orientation::Vertical, 0);
    clock.set_valign(Align::Start);
    clock.add_css_class("lock-clock");
    clock.append(&time);
    clock.append(&date);
    let tick = |time: &Label, date: &Label| {
        if let Ok(now) = glib::DateTime::now_local()
            && let (Ok(now_time), Ok(now_date)) = (now.format("%H:%M"), now.format("%A, %-e %B"))
        {
            time.set_text(&now_time);
            date.set_text(&now_date);
        }
    };
    tick(&time, &date);
    // The clock runs for as long as its screen is there.
    glib::timeout_add_seconds_local(
        1,
        glib::clone!(
            #[weak]
            time,
            #[weak]
            date,
            #[upgrade_or]
            glib::ControlFlow::Break,
            move || {
                tick(&time, &date);
                glib::ControlFlow::Continue
            }
        ),
    );

    let user = Label::new(Some(&user_name()));
    user.add_css_class("lock-user");
    let password = PasswordEntry::builder()
        .placeholder_text("Enter Password")
        .show_peek_icon(true)
        .halign(Align::Center)
        .build();
    password.add_css_class("lock-password");
    let message = Label::new(None);
    message.add_css_class("lock-message");
    let login = GBox::new(Orientation::Vertical, 10);
    login.set_valign(Align::End);
    login.add_css_class("lock-login");
    login.append(&user);
    login.append(&password);
    login.append(&message);

    let content = GBox::new(Orientation::Vertical, 0);
    content.add_css_class("lock-content");
    clock.set_vexpand(true);
    content.append(&clock);
    content.append(&login);
    let overlay = Overlay::builder().child(&wallpaper).build();
    overlay.add_overlay(&content);

    let window = ApplicationWindow::builder()
        .application(app)
        .child(&overlay)
        .build();
    window.add_css_class("kestrel-lock");
    window.connect_map(glib::clone!(
        #[weak]
        password,
        move |_| {
            password.grab_focus();
        }
    ));

    password.connect_activate(glib::clone!(
        #[weak]
        app,
        #[weak]
        lock,
        #[weak]
        message,
        move |password| {
            let typed = password.text();
            if typed.is_empty() {
                return;
            }
            // One check at a time.
            password.set_sensitive(false);
            message.set_text("");
            let password = password.clone();
            glib::spawn_future_local(async move {
                let allowed = gio::spawn_blocking(move || crate::auth::check(&typed)).await;
                if allowed.unwrap_or(false) {
                    lock.unlock();
                    // The compositor has to hear of it before the application is gone.
                    gdk::Display::default().inspect(gdk::Display::sync);
                    app.quit();
                    return;
                }
                password.set_text("");
                password.set_sensitive(true);
                password.grab_focus();
                message.set_text("Wrong password");
                password.add_css_class("refused");
                glib::timeout_add_local_once(SHAKE, move || password.remove_css_class("refused"));
            });
        }
    ));
    window
}

/// The user's name as people write it, or else the one they log in with.
fn user_name() -> String {
    let name = glib::real_name();
    // GLib's word for an account without one.
    if name.is_empty() || name == "Unknown" {
        return glib::user_name().to_string_lossy().into_owned();
    }
    name.to_string_lossy().into_owned()
}

/// Switches the keyboard to its first layout and returns the one that was in use.
fn first_layout() -> Option<u64> {
    let state = Ipc::connect()
        .and_then(|mut wayfire| wayfire.call("wayfire/get-keyboard-state", json!({})))
        .ok()?;
    let layout = state["layout-index"].as_u64()?;
    set_layout(0);
    Some(layout)
}

fn set_layout(index: u64) {
    let switched = Ipc::connect().and_then(|mut wayfire| {
        wayfire.call(
            "wayfire/set-keyboard-state",
            json!({ "layout-index": index }),
        )
    });
    if let Err(err) = switched {
        eprintln!("kestrel-lock: cannot switch the keyboard layout: {err}");
    }
}
