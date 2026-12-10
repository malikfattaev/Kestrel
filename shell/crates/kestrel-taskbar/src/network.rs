//! Network status: globe icon when online, popover with connection details.

use gtk::prelude::*;
use gtk::{Box as GBox, Label, Orientation, Popover, glib};

use crate::{icon_button, run};

#[derive(PartialEq)]
struct Link {
    name: String,
    address: String,
}

/// First interface (other than loopback) that has an IPv4 address.
fn active_link() -> Option<Link> {
    let out = run("ip", &["-4", "-br", "addr"])?;
    out.lines().find_map(|line| {
        let mut cols = line.split_whitespace();
        let name = cols.next()?;
        let state = cols.next()?;
        let address = cols.next()?.split('/').next()?;
        (name != "lo" && state == "UP").then(|| Link {
            name: name.into(),
            address: address.into(),
        })
    })
}

/// Human name and panel icon for an interface.
fn kind(name: &str) -> (&'static str, &'static str) {
    if name.starts_with("wl") {
        ("Wi-Fi", "network-wireless-signal-excellent-symbolic")
    } else {
        ("Ethernet", "globe-symbolic")
    }
}

pub fn widget() -> gtk::MenuButton {
    let button = icon_button("network-offline-symbolic");

    let title = Label::builder().xalign(0.0).build();
    title.add_css_class("popover-title");
    let detail = Label::builder().xalign(0.0).build();
    detail.add_css_class("popover-dim");

    let content = GBox::new(Orientation::Vertical, 4);
    content.append(&title);
    content.append(&detail);
    let popover = Popover::builder().child(&content).has_arrow(false).build();
    kestrel_style::fade_in(&popover);
    button.set_popover(Some(&popover));

    let update = {
        let button = button.clone();
        move || match active_link() {
            Some(link) => {
                let (kind, icon) = kind(&link.name);
                button.set_icon_name(icon);
                button.set_tooltip_text(Some(&format!("Connected · {kind}")));
                title.set_text(&format!("Connected · {kind}"));
                detail.set_text(&format!("{}  ·  {}", link.address, link.name));
            }
            None => {
                button.set_icon_name("network-offline-symbolic");
                button.set_tooltip_text(Some("Offline"));
                title.set_text("Not connected");
                detail.set_text("No network connection");
            }
        }
    };
    update();
    glib::timeout_add_seconds_local(5, move || {
        update();
        glib::ControlFlow::Continue
    });
    button
}
