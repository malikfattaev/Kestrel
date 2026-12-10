//! Network: the connection in the bar, and in its popover the Wi-Fi networks to join
//! (NetworkManager through nmcli).

use std::cell::RefCell;
use std::io::Write;
use std::process::{Command, Stdio};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{
    Box as GBox, Button, Image, Label, MenuButton, Orientation, PasswordEntry, PolicyType, Popover,
    ScrolledWindow, Separator, Switch, gio, glib,
};

use crate::{icon_button, run};

/// How long to wait for a network before giving up, in seconds. A wrong password shows up
/// as no answer at all.
const JOIN_WAIT: &str = "20";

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

/// Wi-Fi signal of an interface, 0 to 100, from the kernel's link quality (out of 70).
fn link_quality(name: &str) -> Option<u32> {
    let table = std::fs::read_to_string("/proc/net/wireless").ok()?;
    let line = table
        .lines()
        .find(|line| line.trim_start().starts_with(&format!("{name}:")))?;
    let quality: f32 = line
        .split_whitespace()
        .nth(2)?
        .trim_end_matches('.')
        .parse()
        .ok()?;
    Some((quality / 70.0 * 100.0).clamp(0.0, 100.0) as u32)
}

fn signal_icon(signal: u32) -> &'static str {
    match signal {
        75.. => "network-wireless-signal-excellent-symbolic",
        50.. => "network-wireless-signal-good-symbolic",
        25.. => "network-wireless-signal-ok-symbolic",
        _ => "network-wireless-signal-weak-symbolic",
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Network {
    ssid: String,
    signal: u32,
    /// Empty for open networks, otherwise like "WPA2" or "WPA1 WPA2".
    security: String,
    in_use: bool,
}

impl Network {
    fn secure(&self) -> bool {
        !self.security.is_empty()
    }

    /// NetworkManager's key management for the password: WPA3-only networks use SAE.
    fn key_mgmt(&self) -> &'static str {
        let wpa3_only = self.security.contains("WPA3")
            && !self.security.contains("WPA2")
            && !self.security.contains("WPA1");
        if wpa3_only { "sae" } else { "wpa-psk" }
    }
}

/// Undoes nmcli's terse escaping of ':' and '\'.
fn unescape(field: &str) -> String {
    let mut out = String::with_capacity(field.len());
    let mut chars = field.chars();
    while let Some(c) = chars.next() {
        out.push(if c == '\\' {
            chars.next().unwrap_or(c)
        } else {
            c
        });
    }
    out
}

/// Networks from `nmcli -t -f IN-USE,SIGNAL,SECURITY,SSID device wifi list`, one per name,
/// the one in use first, then by signal. Hidden networks are left out, and so are
/// enterprise and WEP ones, which need more than a password.
fn parse_networks(out: &str) -> Vec<Network> {
    let mut networks: Vec<Network> = Vec::new();
    for line in out.lines() {
        let mut cols = line.splitn(4, ':');
        let (Some(in_use), Some(signal), Some(security), Some(ssid)) =
            (cols.next(), cols.next(), cols.next(), cols.next())
        else {
            continue;
        };
        let ssid = unescape(ssid);
        if ssid.is_empty() || security.contains("802.1X") || security.contains("WEP") {
            continue;
        }
        let network = Network {
            ssid,
            signal: signal.parse().unwrap_or(0),
            security: security.into(),
            in_use: in_use == "*",
        };
        match networks.iter_mut().find(|seen| seen.ssid == network.ssid) {
            Some(seen) => {
                seen.in_use |= network.in_use;
                seen.signal = seen.signal.max(network.signal);
            }
            None => networks.push(network),
        }
    }
    networks.sort_by(|a, b| b.in_use.cmp(&a.in_use).then(b.signal.cmp(&a.signal)));
    networks
}

/// Names of the saved Wi-Fi connections, from `nmcli -t -f NAME,TYPE connection`.
/// Connections made here are named after their network.
fn parse_known(out: &str) -> Vec<String> {
    out.lines()
        .filter_map(|line| line.rsplit_once(':'))
        .filter(|(_, kind)| *kind == "802-11-wireless")
        .map(|(name, _)| unescape(name))
        .collect()
}

/// Runs nmcli off the main thread, with `input` on its stdin; its output, or None if it
/// failed. Untranslated, so the output can be read.
async fn nmcli(args: &[&str], input: Option<String>) -> Option<String> {
    let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    gio::spawn_blocking(move || {
        let mut child = Command::new("nmcli")
            .args(&args)
            .env("LC_ALL", "C")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
            stdin.write_all(input.as_bytes()).ok()?;
        }
        let out = child.wait_with_output().ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    })
    .await
    .ok()
    .flatten()
}

/// Joins a network with a password: a new connection for it, replacing any saved one,
/// that is kept only if it works. The password goes in through stdin, so it never shows
/// in the process list.
async fn join_with_password(network: &Network, password: &str) -> bool {
    let ssid = network.ssid.as_str();
    nmcli(&["connection", "delete", "id", ssid], None).await;
    let added = nmcli(
        &[
            "connection",
            "add",
            "type",
            "wifi",
            "ifname",
            "*",
            "con-name",
            ssid,
            "ssid",
            ssid,
            "wifi-sec.key-mgmt",
            network.key_mgmt(),
        ],
        None,
    )
    .await;
    // "Connection 'name' (uuid) successfully added."
    let Some(uuid) = added.as_deref().and_then(|out| {
        let (_, rest) = out.rsplit_once('(')?;
        Some(rest.split_once(')')?.0.to_string())
    }) else {
        return false;
    };
    let secret = format!("802-11-wireless-security.psk:{password}\n");
    let up = [
        "--wait",
        JOIN_WAIT,
        "connection",
        "up",
        "uuid",
        &uuid,
        "passwd-file",
        "/dev/stdin",
    ];
    if nmcli(&up, Some(secret)).await.is_some() {
        return true;
    }
    nmcli(&["connection", "delete", "uuid", &uuid], None).await;
    false
}

struct Indicator {
    button: MenuButton,
    popover: Popover,
    title: Label,
    detail: Label,
    /// The Wi-Fi part, shown when there is a Wi-Fi device.
    wifi: GBox,
    switch: Switch,
    scroller: ScrolledWindow,
    list: GBox,
    message: Label,
    /// Asks for the password of `joining`, in place of the list.
    join: GBox,
    join_title: Label,
    password: PasswordEntry,
    join_button: Button,
    joining: RefCell<Option<Network>>,
    known: RefCell<Vec<String>>,
}

pub fn widget() -> MenuButton {
    let button = icon_button("network-offline-symbolic");

    let title = Label::builder().xalign(0.0).build();
    title.add_css_class("popover-title");
    let detail = Label::builder().xalign(0.0).build();
    detail.add_css_class("popover-dim");

    let wifi_label = Label::builder()
        .label("Wi-Fi")
        .xalign(0.0)
        .hexpand(true)
        .build();
    wifi_label.add_css_class("popover-title");
    let switch = Switch::builder().valign(gtk::Align::Center).build();
    let header = GBox::new(Orientation::Horizontal, 8);
    header.append(&wifi_label);
    header.append(&switch);

    let list = GBox::new(Orientation::Vertical, 0);
    let scroller = ScrolledWindow::builder()
        .child(&list)
        .hscrollbar_policy(PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(280)
        .build();
    let message = Label::builder()
        .xalign(0.0)
        .wrap(true)
        .visible(false)
        .build();
    message.add_css_class("popover-dim");

    let join_title = Label::builder().xalign(0.0).wrap(true).build();
    let password = PasswordEntry::builder()
        .show_peek_icon(true)
        .placeholder_text("Password")
        .build();
    let cancel = Button::with_label("Cancel");
    let join_button = Button::with_label("Join");
    join_button.add_css_class("suggested-action");
    let actions = GBox::new(Orientation::Horizontal, 8);
    actions.set_halign(gtk::Align::End);
    actions.append(&cancel);
    actions.append(&join_button);
    let join = GBox::new(Orientation::Vertical, 8);
    join.append(&join_title);
    join.append(&password);
    join.append(&actions);
    join.set_visible(false);

    let wifi = GBox::new(Orientation::Vertical, 6);
    wifi.append(&Separator::new(Orientation::Horizontal));
    wifi.append(&header);
    wifi.append(&scroller);
    wifi.append(&join);
    wifi.append(&message);

    let content = GBox::new(Orientation::Vertical, 4);
    content.set_width_request(280);
    content.append(&title);
    content.append(&detail);
    content.append(&wifi);
    let popover = Popover::builder().child(&content).has_arrow(false).build();
    crate::bar_popover(&popover);
    button.set_popover(Some(&popover));

    let indicator = Rc::new(Indicator {
        button: button.clone(),
        popover: popover.clone(),
        title,
        detail,
        wifi,
        switch,
        scroller,
        list,
        message,
        join,
        join_title,
        password,
        join_button,
        joining: RefCell::new(None),
        known: RefCell::new(Vec::new()),
    });

    popover.connect_show({
        let indicator = indicator.clone();
        move |_| {
            indicator.show_list(None);
            indicator.update();
            glib::spawn_future_local(indicator.clone().load());
        }
    });
    indicator.switch.connect_state_set({
        let indicator = indicator.clone();
        move |_, on| {
            glib::spawn_future_local(indicator.clone().set_wifi(on));
            // The switch shows the new state once the radio has changed.
            glib::Propagation::Stop
        }
    });
    cancel.connect_clicked({
        let indicator = indicator.clone();
        move |_| indicator.show_list(None)
    });
    indicator.join_button.connect_clicked({
        let indicator = indicator.clone();
        move |_| {
            glib::spawn_future_local(indicator.clone().submit_password());
        }
    });
    indicator.password.connect_activate({
        let indicator = indicator.clone();
        move |_| {
            glib::spawn_future_local(indicator.clone().submit_password());
        }
    });

    indicator.update();
    glib::spawn_future_local(indicator.clone().load());
    glib::timeout_add_seconds_local(5, move || {
        indicator.update();
        glib::ControlFlow::Continue
    });
    button
}

impl Indicator {
    /// The connection in the bar and at the top of the popover.
    fn update(&self) {
        let Some(link) = active_link() else {
            self.button.set_icon_name("network-offline-symbolic");
            self.title.set_text("Not connected");
            self.detail.set_text("No network connection");
            return;
        };
        let (kind, icon) = if link.name.starts_with("wl") {
            (
                "Wi-Fi",
                signal_icon(link_quality(&link.name).unwrap_or(100)),
            )
        } else {
            ("Ethernet", "globe-symbolic")
        };
        self.button.set_icon_name(icon);
        self.title.set_text(&format!("Connected · {kind}"));
        self.detail
            .set_text(&format!("{}  ·  {}", link.address, link.name));
    }

    /// Reads the Wi-Fi state and lists the networks.
    async fn load(self: Rc<Self>) {
        if let Some(networks) = self.read().await {
            self.fill(&networks, "No networks found");
        }
    }

    /// Shows the Wi-Fi state and returns the networks if Wi-Fi is on. The list rescans
    /// if it is old.
    async fn read(&self) -> Option<Vec<Network>> {
        let devices = nmcli(&["-t", "-f", "TYPE", "device"], None).await;
        let has_wifi = devices.is_some_and(|out| out.lines().any(|kind| kind == "wifi"));
        self.wifi.set_visible(has_wifi);
        if !has_wifi {
            return None;
        }
        let on = nmcli(&["-t", "-f", "WIFI", "general"], None)
            .await
            .is_some_and(|out| out.trim() == "enabled");
        self.switch.set_state(on);
        self.switch.set_active(on);
        self.scroller.set_visible(on);
        if !on {
            return None;
        }
        if let Some(out) = nmcli(&["-t", "-f", "NAME,TYPE", "connection"], None).await {
            self.known.replace(parse_known(&out));
        }
        let list = [
            "-t",
            "-f",
            "IN-USE,SIGNAL,SECURITY,SSID",
            "device",
            "wifi",
            "list",
        ];
        let networks = nmcli(&list, None).await.map(|out| parse_networks(&out));
        Some(networks.unwrap_or_default())
    }

    /// Lists the networks, or says `empty` if there are none.
    fn fill(self: &Rc<Self>, networks: &[Network], empty: &str) {
        while let Some(row) = self.list.first_child() {
            self.list.remove(&row);
        }
        if networks.is_empty() {
            let none = Label::builder().label(empty).xalign(0.0).build();
            none.add_css_class("popover-dim");
            none.set_margin_start(10);
            self.list.append(&none);
        }
        for network in networks {
            self.list.append(&self.row(network));
        }
    }

    /// A network to join: signal, name, a lock if it has a password, a check if in use.
    fn row(self: &Rc<Self>, network: &Network) -> Button {
        let name = Label::builder()
            .label(&network.ssid)
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        let content = GBox::new(Orientation::Horizontal, 10);
        content.append(&Image::from_icon_name(signal_icon(network.signal)));
        content.append(&name);
        if network.secure() {
            let lock = Image::from_icon_name("system-lock-screen-symbolic");
            lock.set_opacity(0.6);
            content.append(&lock);
        }
        let check = Image::from_icon_name("object-select-symbolic");
        // Kept in place when unchecked, so the rows line up.
        check.set_opacity(if network.in_use { 1.0 } else { 0.0 });
        content.append(&check);

        let row = Button::builder().child(&content).build();
        row.add_css_class("menu-item");
        let weak = Rc::downgrade(self);
        let network = network.clone();
        row.connect_clicked(move |_| {
            if let Some(indicator) = weak.upgrade() {
                glib::spawn_future_local(indicator.pick(network.clone()));
            }
        });
        row
    }

    /// The list, with a message under it if there is one.
    fn show_list(&self, message: Option<&str>) {
        self.joining.replace(None);
        self.join.set_visible(false);
        self.password.set_text("");
        self.scroller.set_visible(self.switch.is_active());
        self.scroller.set_sensitive(true);
        self.message.set_visible(message.is_some());
        self.message.set_text(message.unwrap_or_default());
    }

    /// Asks for the password of `network`, with a message such as why it is asked again.
    fn ask_password(&self, network: Network, message: Option<&str>) {
        self.join_title
            .set_text(&format!("Enter the password for “{}”", network.ssid));
        self.joining.replace(Some(network));
        self.scroller.set_visible(false);
        self.join.set_visible(true);
        self.join.set_sensitive(true);
        self.join_button.set_label("Join");
        self.message.set_visible(message.is_some());
        self.message.set_text(message.unwrap_or_default());
        self.password.grab_focus();
    }

    async fn pick(self: Rc<Self>, network: Network) {
        if network.in_use {
            return;
        }
        let known = self.known.borrow().contains(&network.ssid);
        if network.secure() && !known {
            self.ask_password(network, None);
            return;
        }
        self.scroller.set_sensitive(false);
        self.message.set_visible(true);
        self.message
            .set_text(&format!("Joining “{}”…", network.ssid));
        let args = [
            "--wait",
            JOIN_WAIT,
            "device",
            "wifi",
            "connect",
            &network.ssid,
        ];
        if nmcli(&args, None).await.is_some() {
            self.popover.popdown();
            self.update();
        } else if network.secure() {
            // The saved password no longer works.
            self.ask_password(network, Some("Couldn't join. Check the password."));
        } else {
            self.show_list(Some(&format!("Couldn't join “{}”.", network.ssid)));
        }
    }

    async fn submit_password(self: Rc<Self>) {
        let Some(network) = self.joining.borrow().clone() else {
            return;
        };
        let password = self.password.text();
        if password.is_empty() || !self.join.is_sensitive() {
            return;
        }
        self.join.set_sensitive(false);
        self.join_button.set_label("Joining…");
        self.message.set_visible(false);
        if join_with_password(&network, &password).await {
            self.popover.popdown();
            self.update();
        } else {
            self.ask_password(network, Some("Couldn't join. Check the password."));
        }
    }

    async fn set_wifi(self: Rc<Self>, on: bool) {
        if on == self.switch.state() {
            return;
        }
        let radio = if on { "on" } else { "off" };
        if nmcli(&["radio", "wifi", radio], None).await.is_some() {
            self.switch.set_state(on);
            self.show_list(None);
            if on {
                // Networks show up once the device has scanned, a few seconds after.
                self.fill(&[], "Searching…");
                let mut networks = Vec::new();
                for _ in 0..10 {
                    glib::timeout_future_seconds(1).await;
                    // None once Wi-Fi is off again.
                    match self.read().await {
                        Some(found) => networks = found,
                        None => break,
                    }
                    if !networks.is_empty() {
                        break;
                    }
                }
                self.fill(&networks, "No networks found");
            } else {
                self.clone().load().await;
            }
        } else {
            self.switch.set_active(self.switch.state());
        }
        self.update();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn networks_are_merged_filtered_and_sorted() {
        let out = " :40:WPA2:Home\n\
                   *:70:WPA2:Home\n\
                   \x20:90::Cafe\\: Free\n\
                   \x20:80:WPA2 802.1X:Work\n\
                   \x20:60::\n";
        let networks = parse_networks(out);
        let names: Vec<_> = networks.iter().map(|n| n.ssid.as_str()).collect();
        assert_eq!(names, ["Home", "Cafe: Free"]);
        assert!(networks[0].in_use && networks[0].signal == 70);
        assert!(!networks[1].secure());
    }

    #[test]
    fn wpa3_only_networks_use_sae() {
        let network = |security: &str| Network {
            ssid: "x".into(),
            signal: 0,
            security: security.into(),
            in_use: false,
        };
        assert_eq!(network("WPA3").key_mgmt(), "sae");
        assert_eq!(network("WPA2 WPA3").key_mgmt(), "wpa-psk");
    }

    #[test]
    fn known_networks_are_wifi_connections() {
        let out = "Home:802-11-wireless\nWired:802-3-ethernet\nA\\:B:802-11-wireless\n";
        assert_eq!(parse_known(out), ["Home", "A:B"]);
    }
}
