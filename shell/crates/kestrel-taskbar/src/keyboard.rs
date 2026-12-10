//! The keyboard layout in use, as its short name ("EN", "RU") in the tray; a click lists
//! the layouts to pick from. It shows only with more than one layout to choose between.
//!
//! Wayfire holds the layouts, which the session and Settings give it from
//! org.kestrel.keyboard, and tells which one is in use over its IPC socket. It says
//! nothing when Settings changes them, so the indicator follows those settings too.

use std::cell::RefCell;
use std::io;
use std::os::fd::{AsFd, AsRawFd};
use std::rc::Rc;

use gtk::glib::{ControlFlow, IOCondition};
use gtk::prelude::*;
use gtk::{ArrowType, Box as GBox, Button, Image, Label, MenuButton, Orientation, Popover, gio};
use kestrel_wayfire::Ipc;
use serde_json::{Value, json};

/// Wayfire's event for a change of the layouts, the one in use, or the modifier keys held.
const STATE_CHANGED: &str = "keyboard-modifier-state-changed";
const SCHEMA: &str = "org.kestrel.keyboard";

struct Indicator {
    button: MenuButton,
    label: Label,
    rows: GBox,
    /// Says which keys switch layouts.
    hint: Label,
    popover: Popover,
    requests: RefCell<Ipc>,
    /// The layouts' short names, in Wayfire's order.
    briefs: RefCell<Vec<String>>,
    /// The layouts' names and which one is in use, as shown.
    shown: RefCell<(Vec<String>, usize)>,
    /// Kept to hear of its changes.
    settings: gio::Settings,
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
        let state = requests.call("wayfire/get-keyboard-state", json!({}))?;

        let label = Label::new(None);
        label.add_css_class("keyboard-layout");
        let rows = GBox::new(Orientation::Vertical, 0);
        let hint = Label::builder().xalign(0.0).build();
        hint.add_css_class("popover-dim");
        hint.add_css_class("keyboard-hint");
        let content = GBox::new(Orientation::Vertical, 6);
        content.append(&rows);
        content.append(&hint);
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
            hint,
            popover,
            requests: RefCell::new(requests),
            briefs: RefCell::default(),
            shown: RefCell::default(),
            settings: gio::Settings::new(SCHEMA),
        });
        indicator.show(&state);
        indicator.read_switch();
        // Settings has given Wayfire the new ones by the time this hears of them.
        let weak = Rc::downgrade(&indicator);
        indicator.settings.connect_changed(None, move |_, _| {
            if let Some(indicator) = weak.upgrade() {
                indicator.refresh();
            }
        });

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

    /// Asks Wayfire for the layouts and the switching keys again.
    fn refresh(self: &Rc<Self>) {
        let state = self
            .requests
            .borrow_mut()
            .call("wayfire/get-keyboard-state", json!({}));
        match state {
            Ok(state) => self.show(&state),
            Err(err) => eprintln!("kestrel-taskbar: cannot read the keyboard layouts: {err}"),
        }
        self.read_switch();
    }

    /// Reads the layouts' short names, for the layouts Wayfire's settings have now.
    fn read_layouts(&self) {
        let layouts = self.option("input/xkb_layout");
        let briefs = kestrel_xkb::find(layouts.split(','))
            .into_iter()
            .map(|layout| layout.brief)
            .collect();
        self.briefs.replace(briefs);
    }

    /// Reads which keys switch layouts, from Wayfire's settings.
    fn read_switch(&self) {
        let options = self.option("input/xkb_options");
        let switch = kestrel_xkb::switch(options.split(','));
        self.hint
            .set_text(&switch.map_or_else(String::new, |(_, keys)| format!("{keys} switches")));
        self.hint.set_visible(switch.is_some());
    }

    fn option(&self, name: &str) -> String {
        let reply = self
            .requests
            .borrow_mut()
            .call("wayfire/get-config-option", json!({ "option": name }));
        match reply {
            Ok(reply) => reply["value"].as_str().unwrap_or_default().to_owned(),
            Err(err) => {
                eprintln!("kestrel-taskbar: cannot read the keyboard settings: {err}");
                String::new()
            }
        }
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
        // The first time, or Settings changed the layouts.
        if self.shown.borrow().0 != names {
            self.read_layouts();
        }
        self.button.set_visible(names.len() > 1);
        self.label.set_text(&self.brief(current));
        while let Some(row) = self.rows.first_child() {
            self.rows.remove(&row);
        }
        for (index, name) in names.iter().enumerate() {
            self.rows.append(&self.row(index, name, index == current));
        }
        self.shown.replace((names, current));
    }

    fn brief(&self, index: usize) -> String {
        self.briefs.borrow().get(index).cloned().unwrap_or_default()
    }

    /// A layout to pick in the list, checked if it is the one in use.
    fn row(self: &Rc<Self>, index: usize, name: &str, current: bool) -> Button {
        let brief = Label::new(Some(&self.brief(index)));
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
