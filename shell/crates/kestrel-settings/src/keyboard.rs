//! Keyboard: the layouts to type in, in order, and the keys that switch between them.
//!
//! They are org.kestrel.keyboard, which the session gives Wayfire at login. A change here
//! goes to the running Wayfire first, so whoever follows the settings, like the taskbar,
//! finds Wayfire changed already.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{
    Align, Box as GBox, Button, CustomFilter, FilterListModel, Label, ListView, Orientation,
    ScrolledWindow, SearchEntry, SignalListItemFactory, SingleSelection, StringList, gio, glib,
};
use kestrel_wayfire::Ipc;
use kestrel_xkb::Layout;
use serde_json::Map;

const SCHEMA: &str = "org.kestrel.keyboard";
/// Keyboard options that switch layouts start with this.
const SWITCH_GROUP: &str = "grp:";

pub fn page() -> adw::PreferencesPage {
    let settings = gio::Settings::new(SCHEMA);
    let layouts = adw::PreferencesGroup::builder()
        .title("Layouts")
        .description("The first one is in use when you log in or unlock.")
        .build();
    let rows = Rc::new(RefCell::new(Vec::<adw::ActionRow>::new()));
    let add = adw::ButtonRow::builder()
        .title("Add Layout…")
        .start_icon_name("list-add-symbolic")
        .build();
    layouts.add(&add);

    let show = glib::clone!(
        #[weak]
        layouts,
        #[weak]
        add,
        #[strong]
        settings,
        move || {
            for row in rows.borrow_mut().drain(..) {
                layouts.remove(&row);
            }
            // The add row stays last.
            layouts.remove(&add);
            let ids = settings.strv("layouts");
            let known = kestrel_xkb::find(ids.iter().map(|id| id.as_str()));
            for (index, layout) in known.iter().enumerate() {
                let row = layout_row(&settings, layout, index, known.len());
                layouts.add(&row);
                rows.borrow_mut().push(row);
            }
            layouts.add(&add);
        }
    );
    show();
    settings.connect_changed(Some("layouts"), move |_, _| show());

    let page = adw::PreferencesPage::new();
    add.connect_activated(glib::clone!(
        #[weak]
        page,
        #[strong]
        settings,
        move |_| choose_layout(&page, &settings)
    ));

    let switching = adw::PreferencesGroup::new();
    switching.add(&switch_row(&settings));
    page.add(&layouts);
    page.add(&switching);
    page
}

/// A layout in the list: its short and full names, and buttons to move it first or
/// remove it.
fn layout_row(
    settings: &gio::Settings,
    layout: &Layout,
    index: usize,
    count: usize,
) -> adw::ActionRow {
    let brief = Label::new(Some(&layout.brief));
    brief.add_css_class("dim-label");
    brief.set_width_chars(3);
    let row = adw::ActionRow::builder().title(&layout.description).build();
    row.add_prefix(&brief);

    let button = |icon: &str, tooltip: &str| {
        let button = Button::builder()
            .icon_name(icon)
            .tooltip_text(tooltip)
            .valign(Align::Center)
            .build();
        button.add_css_class("flat");
        row.add_suffix(&button);
        button
    };
    if index > 0 {
        let first = button("go-up-symbolic", "Make First");
        let (settings, id) = (settings.clone(), layout.id.clone());
        first.connect_clicked(move |_| {
            change(&settings, |ids| {
                ids.retain(|other| *other != id);
                ids.insert(0, id.clone());
            })
        });
    }
    let remove = button("user-trash-symbolic", "Remove");
    // There is always a layout to type in.
    remove.set_sensitive(count > 1);
    let (settings, id) = (settings.clone(), layout.id.clone());
    remove.connect_clicked(move |_| change(&settings, |ids| ids.retain(|other| *other != id)));
    row
}

/// Changes the list of layouts.
fn change(settings: &gio::Settings, edit: impl FnOnce(&mut Vec<String>)) {
    let mut layouts = strings(settings, "layouts");
    edit(&mut layouts);
    save(settings, "layouts", layouts);
}

fn strings(settings: &gio::Settings, key: &str) -> Vec<String> {
    settings
        .strv(key)
        .iter()
        .map(|value| value.to_string())
        .collect()
}

/// Gives the running Wayfire the layouts and options with `key` changed, then saves it.
fn save(settings: &gio::Settings, key: &str, value: Vec<String>) {
    let mut options = Map::new();
    for (setting, option) in [
        ("layouts", "input/xkb_layout"),
        ("options", "input/xkb_options"),
    ] {
        let values = if setting == key {
            value.clone()
        } else {
            strings(settings, setting)
        };
        options.insert(option.into(), values.join(",").into());
    }
    if let Err(err) = Ipc::connect().and_then(|mut wayfire| wayfire.set_options(options)) {
        eprintln!("kestrel-settings: cannot give the compositor the keyboard settings: {err}");
    }
    if let Err(err) = settings.set_strv(key, value) {
        eprintln!("kestrel-settings: cannot save the keyboard settings: {err}");
    }
}

/// Lets the user pick a layout to add, from every one there is, by searching their names.
fn choose_layout(parent: &adw::PreferencesPage, settings: &gio::Settings) {
    let chosen = settings.strv("layouts");
    let mut layouts: Vec<Layout> = kestrel_xkb::all()
        .into_iter()
        .filter(|layout| !chosen.iter().any(|id| id == layout.id.as_str()))
        .collect();
    layouts.sort_by_cached_key(|layout| layout.description.to_lowercase());
    let layouts = Rc::new(layouts);

    // The list holds the layouts' places in `layouts`.
    let places: Vec<String> = (0..layouts.len()).map(|place| place.to_string()).collect();
    let model = StringList::new(&places.iter().map(String::as_str).collect::<Vec<_>>());
    let layout_at = {
        let layouts = Rc::clone(&layouts);
        move |item: &glib::Object| -> Option<Layout> {
            let place: usize = item
                .downcast_ref::<gtk::StringObject>()?
                .string()
                .parse()
                .ok()?;
            layouts.get(place).cloned()
        }
    };

    let search = SearchEntry::builder()
        .placeholder_text("Search layouts")
        .hexpand(true)
        .build();
    let filter = CustomFilter::new(glib::clone!(
        #[weak]
        search,
        #[strong]
        layout_at,
        #[upgrade_or]
        true,
        move |item| {
            let query = search.text().to_lowercase();
            layout_at(item).is_some_and(|layout| {
                layout.description.to_lowercase().contains(&query)
                    || layout.id.to_lowercase().contains(&query)
            })
        }
    ));
    search.connect_search_changed(glib::clone!(
        #[weak]
        filter,
        move |_| filter.changed(gtk::FilterChange::Different)
    ));

    let factory = SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let brief = Label::builder().width_chars(3).xalign(0.0).build();
        brief.add_css_class("dim-label");
        let name = Label::builder().xalign(0.0).hexpand(true).build();
        let content = GBox::new(Orientation::Horizontal, 12);
        content.append(&brief);
        content.append(&name);
        item.set_child(Some(&content));
    });
    factory.connect_bind(glib::clone!(
        #[strong]
        layout_at,
        move |_, item| {
            let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            let (Some(layout), Some(content)) =
                (item.item().and_then(|item| layout_at(&item)), item.child())
            else {
                return;
            };
            if let (Some(brief), Some(name)) = (
                content.first_child().and_downcast::<Label>(),
                content.last_child().and_downcast::<Label>(),
            ) {
                brief.set_text(&layout.brief);
                name.set_text(&layout.description);
            }
        }
    ));
    let list = ListView::builder()
        .model(&SingleSelection::new(Some(FilterListModel::new(
            Some(model),
            Some(filter),
        ))))
        .factory(&factory)
        .single_click_activate(true)
        .build();
    list.add_css_class("navigation-sidebar");

    let header = adw::HeaderBar::builder().title_widget(&search).build();
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.set_content(Some(
        &ScrolledWindow::builder().child(&list).vexpand(true).build(),
    ));
    let dialog = adw::Dialog::builder()
        .title("Add Layout")
        .content_width(420)
        .content_height(520)
        .child(&view)
        .build();
    let settings = settings.clone();
    list.connect_activate(glib::clone!(
        #[weak]
        dialog,
        move |list, position| {
            let item = list.model().and_then(|model| model.item(position));
            if let Some(layout) = item.and_then(|item| layout_at(&item)) {
                change(&settings, |ids| ids.push(layout.id));
                dialog.close();
            }
        }
    ));
    // Typing goes to the search at once.
    dialog.set_focus(Some(&search));
    dialog.present(Some(parent));
}

/// The keys that switch layouts.
fn switch_row(settings: &gio::Settings) -> adw::ComboRow {
    let labels: Vec<&str> = kestrel_xkb::SWITCHES
        .iter()
        .map(|(_, keys)| *keys)
        .collect();
    let options = settings.strv("options");
    let current = kestrel_xkb::switch(options.iter().map(|option| option.as_str()))
        .and_then(|(option, _)| {
            kestrel_xkb::SWITCHES
                .iter()
                .position(|(offered, _)| *offered == option)
        })
        .unwrap_or(0);
    let row = adw::ComboRow::builder()
        .title("Switch Layouts With")
        .model(&StringList::new(&labels))
        .selected(current as u32)
        .build();
    let settings = settings.clone();
    row.connect_selected_notify(move |row| {
        let Some((option, _)) = kestrel_xkb::SWITCHES.get(row.selected() as usize) else {
            return;
        };
        let mut options = strings(&settings, "options");
        options.retain(|option| !option.starts_with(SWITCH_GROUP));
        options.push((*option).to_owned());
        save(&settings, "options", options);
    });
    row
}
