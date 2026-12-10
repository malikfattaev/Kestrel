//! The keyboard layout in use, as its short name ("EN", "RU") in the tray; a click lists
//! the layouts to pick from. It shows only with more than one layout to choose between.
//!
//! Wayfire holds the layouts, which the session gives it from org.kestrel.keyboard, and
//! tells which one is in use over its IPC socket.

use std::cell::RefCell;
use std::io;
use std::os::fd::{AsFd, AsRawFd};
use std::rc::Rc;

use gtk::glib::{ControlFlow, IOCondition};
use gtk::prelude::*;
use gtk::{ArrowType, Box as GBox, Button, Image, Label, MenuButton, Orientation, Popover};
use kestrel_wayfire::Ipc;
use roxmltree::{Document, Node, ParsingOptions};
use serde_json::{Value, json};

/// Where xkeyboard-config describes its layouts.
const REGISTRY: &str = "/usr/share/X11/xkb/rules/evdev.xml";
/// Wayfire's event for a change of the layout in use, or of the modifier keys held.
const STATE_CHANGED: &str = "keyboard-modifier-state-changed";
/// The keyboard option that switches layouts with Super+Space.
const SUPER_SPACE: &str = "grp:win_space_toggle";

struct Indicator {
    button: MenuButton,
    label: Label,
    rows: GBox,
    popover: Popover,
    requests: RefCell<Ipc>,
    /// The layouts' short names, in Wayfire's order.
    briefs: Vec<String>,
    /// The layouts' names and which one is in use, as shown.
    shown: RefCell<(Vec<String>, usize)>,
}

/// The tray's layout button, or None without a compositor to ask.
pub fn widget() -> Option<MenuButton> {
    match Indicator::connect() {
        Ok(indicator) => Some(indicator.button.clone()),
        Err(err) => {
            eprintln!("kestrel-taskbar: no keyboard layouts from the compositor: {err}");
            None
        }
    }
}

impl Indicator {
    fn connect() -> io::Result<Rc<Self>> {
        // Events and requests on separate connections, so replies never mix with events.
        let mut requests = Ipc::connect()?;
        let mut events = Ipc::connect()?;
        events.call(
            "window-rules/events/watch",
            json!({ "events": [STATE_CHANGED] }),
        )?;
        let mut option = |name: &str| {
            let reply = requests.call("wayfire/get-config-option", json!({ "option": name }))?;
            Ok::<_, io::Error>(reply["value"].as_str().unwrap_or_default().to_owned())
        };
        let briefs = briefs(&option("input/xkb_layout")?);
        let options = option("input/xkb_options")?;
        let state = requests.call("wayfire/get-keyboard-state", json!({}))?;

        let label = Label::new(None);
        label.add_css_class("keyboard-layout");
        let rows = GBox::new(Orientation::Vertical, 0);
        let content = GBox::new(Orientation::Vertical, 6);
        content.append(&rows);
        if options.split(',').any(|option| option == SUPER_SPACE) {
            let hint = Label::builder()
                .label("Super + Space switches")
                .xalign(0.0)
                .build();
            hint.add_css_class("popover-dim");
            hint.add_css_class("keyboard-hint");
            content.append(&hint);
        }
        let popover = Popover::builder().child(&content).has_arrow(false).build();
        popover.add_css_class("keyboard-popover");
        crate::bar_popover(&popover);
        let button = MenuButton::builder()
            .child(&label)
            .popover(&popover)
            .direction(ArrowType::Up)
            .tooltip_text("Keyboard Layout")
            .visible(false)
            .build();
        button.add_css_class("tray-button");

        let indicator = Rc::new(Self {
            button,
            label,
            rows,
            popover,
            requests: RefCell::new(requests),
            briefs,
            shown: RefCell::default(),
        });
        indicator.show(&state);

        let fd = events.as_fd().as_raw_fd();
        let following = Rc::clone(&indicator);
        glib_unix::unix_fd_add_local(fd, IOCondition::IN, move |_, _| match events.receive() {
            Ok(event) => {
                if event["event"] == STATE_CHANGED {
                    following.show(&event["state"]);
                }
                ControlFlow::Continue
            }
            Err(err) => {
                eprintln!("kestrel-taskbar: lost the compositor's keyboard events: {err}");
                ControlFlow::Break
            }
        });
        Ok(indicator)
    }

    /// Shows Wayfire's keyboard state: its layouts and the one in use.
    fn show(self: &Rc<Self>, state: &Value) {
        let names: Vec<String> = state["possible-layouts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|name| name.as_str().map(str::to_owned))
            .collect();
        let current = state["layout-index"].as_u64().unwrap_or(0) as usize;
        // Mostly it is a modifier key that changed.
        if !names.is_empty() && *self.shown.borrow() == (names.clone(), current) {
            return;
        }
        self.button.set_visible(names.len() > 1);
        self.label.set_text(self.brief(current));
        while let Some(row) = self.rows.first_child() {
            self.rows.remove(&row);
        }
        for (index, name) in names.iter().enumerate() {
            self.rows.append(&self.row(index, name, index == current));
        }
        self.shown.replace((names, current));
    }

    fn brief(&self, index: usize) -> &str {
        self.briefs.get(index).map_or("", String::as_str)
    }

    /// A layout to pick in the list, checked if it is the one in use.
    fn row(self: &Rc<Self>, index: usize, name: &str, current: bool) -> Button {
        let brief = Label::new(Some(self.brief(index)));
        brief.add_css_class("keyboard-brief");
        let name = Label::builder()
            .label(name)
            .xalign(0.0)
            .hexpand(true)
            .build();
        let check = Image::from_icon_name("object-select-symbolic");
        // Kept in place when unchecked, so the rows line up.
        check.set_opacity(if current { 1.0 } else { 0.0 });

        let content = GBox::new(Orientation::Horizontal, 10);
        content.append(&brief);
        content.append(&name);
        content.append(&check);
        let row = Button::builder().child(&content).build();
        row.add_css_class("menu-item");
        let weak = Rc::downgrade(self);
        row.connect_clicked(move |_| {
            if let Some(indicator) = weak.upgrade() {
                indicator.switch(index);
            }
        });
        row
    }

    fn switch(&self, index: usize) {
        self.popover.popdown();
        let switched = self.requests.borrow_mut().call(
            "wayfire/set-keyboard-state",
            json!({ "layout-index": index }),
        );
        if let Err(err) = switched {
            eprintln!("kestrel-taskbar: cannot switch the keyboard layout: {err}");
        }
    }
}

/// The short names xkeyboard-config gives the layouts of Wayfire's setting, such as "EN"
/// and "RU" for "us,ru(phonetic)". A layout it does not know goes by its own name.
fn briefs(layouts: &str) -> Vec<String> {
    let registry = std::fs::read_to_string(REGISTRY).unwrap_or_default();
    // The registry names its DTD, which is not read.
    let options = ParsingOptions {
        allow_dtd: true,
        ..Default::default()
    };
    let registry = Document::parse_with_options(&registry, options).ok();
    layouts
        .split(',')
        .map(|layout| {
            let (name, variant) = match layout.split_once('(') {
                Some((name, variant)) => (name, variant.strip_suffix(')')),
                None => (layout, None),
            };
            registry
                .as_ref()
                .and_then(|registry| brief(registry, name, variant))
                .unwrap_or(name)
                .to_uppercase()
        })
        .collect()
}

/// A layout's short name in the registry: its variant's own, if the variant has one.
fn brief<'a>(registry: &'a Document, layout: &str, variant: Option<&str>) -> Option<&'a str> {
    let entry = entries(registry.root(), "layout").find(|entry| named(*entry, layout))?;
    let variant =
        variant.and_then(|variant| entries(entry, "variant").find(|entry| named(*entry, variant)));
    variant
        .and_then(|variant| described(variant, "shortDescription"))
        .or_else(|| described(entry, "shortDescription"))
}

fn entries<'a>(within: Node<'a, 'a>, tag: &'static str) -> impl Iterator<Item = Node<'a, 'a>> {
    within
        .descendants()
        .filter(move |node| node.has_tag_name(tag))
}

fn named(entry: Node, name: &str) -> bool {
    described(entry, "name") == Some(name)
}

/// A field of a layout's or variant's own description.
fn described<'a>(entry: Node<'a, 'a>, field: &str) -> Option<&'a str> {
    let child =
        |node: Node<'a, 'a>, tag: &str| node.children().find(|child| child.has_tag_name(tag));
    child(child(entry, "configItem")?, field)?.text()
}

#[cfg(test)]
mod tests {
    use super::*;

    const REGISTRY: &str = "<xkbConfigRegistry><layoutList>\
        <layout><configItem><name>us</name><shortDescription>en</shortDescription></configItem>\
        <variantList><variant><configItem><name>intl</name></configItem></variant></variantList>\
        </layout>\
        <layout><configItem><name>ru</name><shortDescription>ru</shortDescription></configItem>\
        <variantList><variant><configItem><name>us</name><shortDescription>xx</shortDescription>\
        </configItem></variant></variantList></layout>\
        </layoutList></xkbConfigRegistry>";

    #[test]
    fn a_layout_goes_by_its_own_short_name_unless_its_variant_has_one() {
        let registry = Document::parse(REGISTRY).unwrap();
        assert_eq!(brief(&registry, "us", None), Some("en"));
        assert_eq!(brief(&registry, "us", Some("intl")), Some("en"));
        assert_eq!(brief(&registry, "ru", Some("us")), Some("xx"));
        assert_eq!(brief(&registry, "ru", Some("missing")), Some("ru"));
        assert_eq!(brief(&registry, "zz", None), None);
    }
}
