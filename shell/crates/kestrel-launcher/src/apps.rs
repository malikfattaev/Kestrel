//! The apps that can be opened, how they match a search, and opening them.

use gio_unix::DesktopAppInfo;
use gtk::gio;
use gtk::prelude::*;

use crate::search;

/// Every app that is listed in menus.
pub fn all() -> Vec<DesktopAppInfo> {
    gio::AppInfo::all()
        .into_iter()
        .filter(|app| app.should_show())
        .filter_map(|app| app.downcast::<DesktopAppInfo>().ok())
        .collect()
}

/// The apps matching `query`, best first.
pub fn matching(apps: &[DesktopAppInfo], query: &str) -> Vec<DesktopAppInfo> {
    let mut matches: Vec<(u8, String, &DesktopAppInfo)> = apps
        .iter()
        .filter_map(|app| {
            let name = app.display_name().to_string();
            let rank = search::rank(query, &name, &other_words(app))?;
            Some((rank, name.to_lowercase(), app))
        })
        .collect();
    matches.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    matches.into_iter().map(|(_, _, app)| app.clone()).collect()
}

/// Opens the app on the display of `widget`.
pub fn open(app: &DesktopAppInfo, widget: &impl IsA<gtk::Widget>) {
    let context = WidgetExt::display(widget).app_launch_context();
    if let Err(err) = app.launch(&[], Some(&context)) {
        eprintln!("kestrel-launcher: cannot open {}: {err}", id(app));
    }
}

pub fn id(app: &DesktopAppInfo) -> String {
    app.id().map(Into::into).unwrap_or_default()
}

/// Words that also find the app: what kind of app it is, its keywords, its command.
fn other_words(app: &DesktopAppInfo) -> Vec<String> {
    let mut words: Vec<String> = app.keywords().iter().map(ToString::to_string).collect();
    words.extend(app.generic_name().map(Into::into));
    words.extend(
        app.executable()
            .map(|path| path.to_string_lossy().into_owned()),
    );
    words
}
