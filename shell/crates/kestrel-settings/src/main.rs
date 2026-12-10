//! Kestrel Settings: a sidebar of sections and the settings of the one picked.

mod bluetooth;
mod keyboard;
mod lock;
mod wallpaper;

use adw::prelude::*;
use gtk::{Align, Box as GBox, Image, Label, ListBox, Orientation, Stack, glib};

const APP_ID: &str = "org.kestrel.Settings";

/// A section of the settings, with the page it shows.
struct Section {
    /// Its name in the stack of pages.
    name: &'static str,
    title: &'static str,
    icon: &'static str,
    page: fn() -> adw::PreferencesPage,
}

const SECTIONS: [Section; 4] = [
    Section {
        name: "wallpaper",
        title: "Wallpaper",
        icon: "preferences-desktop-wallpaper-symbolic",
        page: wallpaper::page,
    },
    Section {
        name: "bluetooth",
        title: "Bluetooth",
        icon: "bluetooth-active-symbolic",
        page: bluetooth::page,
    },
    Section {
        name: "keyboard",
        title: "Keyboard",
        icon: "input-keyboard-symbolic",
        page: keyboard::page,
    },
    Section {
        name: "lock",
        title: "Lock & Sleep",
        icon: "system-lock-screen-symbolic",
        page: lock::page,
    },
];

fn main() -> glib::ExitCode {
    let app = adw::Application::builder().application_id(APP_ID).build();
    app.connect_activate(|app| {
        // A second launch brings the open window forward.
        if let Some(window) = app.active_window() {
            window.present();
            return;
        }
        let style = gtk::CssProvider::new();
        style.load_from_string(include_str!("style.css"));
        if let Some(display) = gtk::gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &style,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
        build(app).present();
    });
    app.run()
}

fn build(app: &adw::Application) -> adw::ApplicationWindow {
    let pages = Stack::new();
    let sections = ListBox::new();
    sections.add_css_class("navigation-sidebar");
    for section in &SECTIONS {
        pages.add_titled(&(section.page)(), Some(section.name), section.title);
        let row = GBox::new(Orientation::Horizontal, 12);
        row.append(&Image::from_icon_name(section.icon));
        row.append(
            &Label::builder()
                .label(section.title)
                .halign(Align::Start)
                .build(),
        );
        sections.append(&row);
    }

    let content = adw::NavigationPage::builder().child(&{
        let view = adw::ToolbarView::new();
        view.add_top_bar(&adw::HeaderBar::new());
        view.set_content(Some(&pages));
        view
    });
    let content = content.title(SECTIONS[0].title).build();
    sections.connect_row_selected(glib::clone!(
        #[weak]
        pages,
        #[weak]
        content,
        move |_, row| {
            if let Some(section) = row.and_then(|row| SECTIONS.get(row.index() as usize)) {
                pages.set_visible_child_name(section.name);
                content.set_title(section.title);
            }
        }
    ));
    sections.select_row(sections.row_at_index(0).as_ref());

    let sidebar = adw::ToolbarView::new();
    sidebar.add_top_bar(&adw::HeaderBar::new());
    sidebar.set_content(Some(&sections));
    let split = adw::NavigationSplitView::builder()
        .sidebar(&adw::NavigationPage::new(&sidebar, "Settings"))
        .content(&content)
        .build();

    adw::ApplicationWindow::builder()
        .application(app)
        .title("Settings")
        .content(&split)
        .build()
}
