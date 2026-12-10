//! Lock & Sleep: how long the computer waits, without activity, before it locks the screen
//! and turns the display off, and before it goes to sleep.
//!
//! The times are org.kestrel.power. kestrel-idle.service waits them out, and Wayfire turns
//! the display off; both are told at once.

use std::ffi::OsStr;

use adw::prelude::*;
use gtk::{StringList, gio};
use kestrel_wayfire::Ipc;
use serde_json::{Map, json};

const SCHEMA: &str = "org.kestrel.power";
const IDLE_SERVICE: &str = "kestrel-idle.service";

/// The times offered, in seconds; 0 for never.
const LOCK_TIMES: [u32; 8] = [0, 60, 120, 300, 600, 900, 1800, 3600];
const SLEEP_TIMES: [u32; 6] = [0, 900, 1800, 3600, 7200, 10800];

pub fn page() -> adw::PreferencesPage {
    let settings = gio::Settings::new(SCHEMA);
    let screen = adw::PreferencesGroup::new();
    screen.add(&time_row(
        &settings,
        "lock-after",
        "Lock After",
        "The display turns off then too",
        &LOCK_TIMES,
    ));
    let sleep = adw::PreferencesGroup::new();
    sleep.add(&time_row(
        &settings,
        "sleep-after",
        "Sleep After",
        "The screen locks first",
        &SLEEP_TIMES,
    ));
    let page = adw::PreferencesPage::new();
    page.add(&screen);
    page.add(&sleep);
    page
}

/// A choice of times for a setting. A time set some other way is offered too.
fn time_row(
    settings: &gio::Settings,
    key: &'static str,
    title: &str,
    subtitle: &str,
    offered: &[u32],
) -> adw::ComboRow {
    let current = settings.uint(key);
    let mut times = offered.to_vec();
    if !times.contains(&current) {
        times.push(current);
        times.sort_unstable_by_key(|&time| if time == 0 { u32::MAX } else { time });
    }
    let names: Vec<String> = times.iter().map(|&time| describe(time)).collect();
    let row = adw::ComboRow::builder()
        .title(title)
        .subtitle(subtitle)
        .model(&StringList::new(
            &names.iter().map(String::as_str).collect::<Vec<_>>(),
        ))
        .selected(times.iter().position(|&time| time == current).unwrap_or(0) as u32)
        .build();
    let settings = settings.clone();
    row.connect_selected_notify(move |row| {
        let Some(&time) = times.get(row.selected() as usize) else {
            return;
        };
        if let Err(err) = settings.set_uint(key, time) {
            eprintln!("kestrel-settings: cannot save {key}: {err}");
            return;
        }
        // Written out, for kestrel-idle to read when it starts again.
        gio::Settings::sync();
        apply(&settings);
    });
    row
}

/// "Never", "5 minutes", "1 hour".
fn describe(seconds: u32) -> String {
    let (count, unit) = match seconds {
        0 => return "Never".to_owned(),
        _ if seconds.is_multiple_of(3600) => (seconds / 3600, "hour"),
        _ if seconds.is_multiple_of(60) => (seconds / 60, "minute"),
        _ => (seconds, "second"),
    };
    format!("{count} {unit}{}", if count == 1 { "" } else { "s" })
}

/// Has the running session follow the settings.
fn apply(settings: &gio::Settings) {
    let lock_after = settings.uint("lock-after");
    let display_off = if lock_after > 0 {
        i64::from(lock_after)
    } else {
        -1
    };
    let mut options = Map::new();
    options.insert("idle/dpms_timeout".into(), json!(display_off));
    if let Err(err) = Ipc::connect().and_then(|mut wayfire| wayfire.set_options(options)) {
        eprintln!(
            "kestrel-settings: cannot tell the compositor when to turn the display off: {err}"
        );
    }
    let restart = ["systemctl", "--user", "restart", IDLE_SERVICE].map(OsStr::new);
    if let Err(err) = gio::Subprocess::newv(&restart, gio::SubprocessFlags::NONE) {
        eprintln!("kestrel-settings: cannot restart {IDLE_SERVICE}: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_read_as_people_say_them() {
        assert_eq!(describe(0), "Never");
        assert_eq!(describe(60), "1 minute");
        assert_eq!(describe(300), "5 minutes");
        assert_eq!(describe(3600), "1 hour");
        assert_eq!(describe(10800), "3 hours");
        assert_eq!(describe(45), "45 seconds");
    }
}
