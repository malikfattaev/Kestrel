//! Bluetooth: turn it on or off, connect the devices paired before, and pair new ones found
//! nearby (BlueZ over D-Bus). It looks for devices only while the page shows.
//!
//! Pairing goes without a pairing agent, so it works for devices that need no code, like
//! most headphones, speakers and mice.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib::Variant;
use gtk::glib::variant::ObjectPath;
use gtk::{Align, Button, Image, gio, glib};

const BLUEZ: &str = "org.bluez";
const ADAPTER: &str = "org.bluez.Adapter1";
const DEVICE: &str = "org.bluez.Device1";
/// Pairing waits for the other device, which may ask its user first.
const CALL_TIMEOUT_MS: i32 = 60_000;

#[derive(Clone, Debug, PartialEq)]
struct Device {
    path: String,
    name: String,
    /// A freedesktop icon name such as "audio-headphones", if the device says.
    icon: Option<String>,
    paired: bool,
    connected: bool,
}

#[derive(Debug, Default, PartialEq)]
struct State {
    /// The adapter's object path and whether it is on; None without Bluetooth.
    adapter: Option<(String, bool)>,
    /// The adapter's devices, by name: the paired ones, and those nearby that have a name.
    devices: Vec<Device>,
}

type Properties = HashMap<String, Variant>;

fn flag(properties: &Properties, name: &str) -> bool {
    properties
        .get(name)
        .and_then(Variant::get::<bool>)
        .unwrap_or(false)
}

fn text(properties: &Properties, name: &str) -> Option<String> {
    properties.get(name).and_then(Variant::get::<String>)
}

/// The state from BlueZ's objects, `a{oa{sa{sv}}}`. The first adapter is the one shown.
fn read_state(objects: &Variant) -> State {
    let mut adapters = Vec::new();
    let mut devices = Vec::new();
    for entry in objects.iter() {
        let path = entry.child_value(0).str().unwrap_or_default().to_string();
        let Some(interfaces) = entry.child_value(1).get::<HashMap<String, Properties>>() else {
            continue;
        };
        if let Some(adapter) = interfaces.get(ADAPTER) {
            adapters.push((path.clone(), flag(adapter, "Powered")));
        }
        if let Some(device) = interfaces.get(DEVICE) {
            let paired = flag(device, "Paired");
            // Unnamed devices nearby would only show their address.
            if !paired && !device.contains_key("Name") {
                continue;
            }
            devices.push(Device {
                name: text(device, "Alias").unwrap_or_else(|| path.clone()),
                icon: text(device, "Icon"),
                paired,
                connected: flag(device, "Connected"),
                path,
            });
        }
    }
    adapters.sort();
    let adapter = adapters.into_iter().next();
    if let Some((path, _)) = &adapter {
        let prefix = format!("{path}/");
        devices.retain(|device| device.path.starts_with(&prefix));
    } else {
        devices.clear();
    }
    devices.sort_by_key(|device| device.name.to_lowercase());
    State { adapter, devices }
}

async fn call(
    bus: &gio::DBusConnection,
    path: &str,
    interface: &str,
    method: &str,
    args: Option<Variant>,
) -> Result<Variant, glib::Error> {
    bus.call_future(
        Some(BLUEZ),
        path,
        interface,
        method,
        args.as_ref(),
        None,
        gio::DBusCallFlags::NONE,
        CALL_TIMEOUT_MS,
    )
    .await
}

async fn set_property(
    bus: &gio::DBusConnection,
    path: &str,
    interface: &str,
    name: &str,
    value: Variant,
) -> Result<Variant, glib::Error> {
    let args = (interface, name, value).to_variant();
    call(
        bus,
        path,
        "org.freedesktop.DBus.Properties",
        "Set",
        Some(args),
    )
    .await
}

struct Bluetooth {
    bus: gio::DBusConnection,
    power: adw::SwitchRow,
    mine: adw::PreferencesGroup,
    nearby: adw::PreferencesGroup,
    /// Shows while looking for devices.
    spinner: adw::Spinner,
    rows: RefCell<Vec<(adw::PreferencesGroup, adw::ActionRow)>>,
    state: RefCell<State>,
    /// What is under way for a device, by path, such as "Connecting…".
    busy: RefCell<HashMap<String, &'static str>>,
    shown: Cell<bool>,
    scanning: Cell<bool>,
    reloading: Cell<bool>,
    signals: RefCell<Option<gio::SignalSubscription>>,
}

pub fn page() -> adw::PreferencesPage {
    let power = adw::SwitchRow::builder().title("Bluetooth").build();
    let top = adw::PreferencesGroup::new();
    top.add(&power);
    let mine = adw::PreferencesGroup::builder().title("My Devices").build();
    let spinner = adw::Spinner::new();
    let nearby = adw::PreferencesGroup::builder()
        .title("Nearby Devices")
        .header_suffix(&spinner)
        .build();
    let page = adw::PreferencesPage::new();
    page.add(&top);
    page.add(&mine);
    page.add(&nearby);

    let bus = match gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE) {
        Ok(bus) => bus,
        Err(err) => {
            eprintln!("kestrel-settings: no system bus: {err}");
            power.set_sensitive(false);
            mine.set_visible(false);
            nearby.set_visible(false);
            return page;
        }
    };
    let bluetooth = Rc::new(Bluetooth {
        bus: bus.clone(),
        power: power.clone(),
        mine,
        nearby,
        spinner,
        rows: RefCell::default(),
        state: RefCell::default(),
        busy: RefCell::default(),
        shown: Cell::new(false),
        scanning: Cell::new(false),
        reloading: Cell::new(false),
        signals: RefCell::default(),
    });
    bluetooth.render();

    // Any change in BlueZ: devices found or gone, paired, connected, the adapter on or off.
    let weak = Rc::downgrade(&bluetooth);
    let signals = bus.subscribe_to_signal(
        Some(BLUEZ),
        None,
        None,
        None,
        None,
        gio::DBusSignalFlags::NONE,
        move |_| {
            if let Some(bluetooth) = weak.upgrade() {
                bluetooth.reload_soon();
            }
        },
    );
    bluetooth.signals.replace(Some(signals));

    power.connect_active_notify(glib::clone!(
        #[weak]
        bluetooth,
        move |power| {
            let on = power.is_active();
            let Some((path, powered)) = bluetooth.state.borrow().adapter.clone() else {
                return;
            };
            if on != powered {
                glib::spawn_future_local(async move {
                    let value = on.to_variant();
                    if let Err(err) =
                        set_property(&bluetooth.bus, &path, ADAPTER, "Powered", value).await
                    {
                        eprintln!("kestrel-settings: cannot turn Bluetooth on or off: {err}");
                        bluetooth.render();
                    }
                });
            }
        }
    ));
    // The page keeps the rest alive.
    page.connect_map(glib::clone!(
        #[strong]
        bluetooth,
        move |_| {
            bluetooth.shown.set(true);
            bluetooth.reload_soon();
        }
    ));
    page.connect_unmap(glib::clone!(
        #[weak]
        bluetooth,
        move |_| {
            bluetooth.shown.set(false);
            bluetooth.scan();
        }
    ));
    glib::spawn_future_local(bluetooth.reload());
    page
}

impl Bluetooth {
    /// Reloads once a burst of changes is over, such as the signal levels of devices
    /// nearby that BlueZ sends while looking.
    fn reload_soon(self: &Rc<Self>) {
        if self.reloading.replace(true) {
            return;
        }
        let bluetooth = self.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(200), move || {
            // Changes from here on reload again.
            bluetooth.reloading.set(false);
            glib::spawn_future_local(bluetooth.reload());
        });
    }

    async fn reload(self: Rc<Self>) {
        let objects = call(
            &self.bus,
            "/",
            "org.freedesktop.DBus.ObjectManager",
            "GetManagedObjects",
            None,
        )
        .await;
        // No BlueZ running reads as no adapter.
        let state = objects
            .map(|reply| read_state(&reply.child_value(0)))
            .unwrap_or_default();
        if *self.state.borrow() != state {
            self.state.replace(state);
            self.render();
        }
        self.scan();
    }

    fn render(self: &Rc<Self>) {
        for (group, row) in self.rows.borrow_mut().drain(..) {
            group.remove(&row);
        }
        let state = self.state.borrow();
        let powered = state.adapter.as_ref().is_some_and(|(_, on)| *on);
        self.power.set_sensitive(state.adapter.is_some());
        self.power.set_active(powered);
        self.power.set_subtitle(if state.adapter.is_some() {
            ""
        } else {
            "This computer has no Bluetooth"
        });
        let mut rows = self.rows.borrow_mut();
        for device in &state.devices {
            let group = if device.paired {
                &self.mine
            } else {
                &self.nearby
            };
            let row = self.row(device);
            group.add(&row);
            rows.push((group.clone(), row));
        }
        self.mine
            .set_visible(powered && state.devices.iter().any(|device| device.paired));
        self.nearby.set_visible(powered);
    }

    /// A device: its kind, name and state. Clicking it pairs a device nearby, and connects
    /// or disconnects a paired one, which can be forgotten too.
    fn row(self: &Rc<Self>, device: &Device) -> adw::ActionRow {
        let theme = gtk::IconTheme::for_display(&self.power.display());
        let icon = device
            .icon
            .as_ref()
            .map(|icon| format!("{icon}-symbolic"))
            .filter(|icon| theme.has_icon(icon))
            .unwrap_or_else(|| "bluetooth-active-symbolic".into());
        let busy = self.busy.borrow().get(&device.path).copied();
        let status = match (busy, device.paired, device.connected) {
            (Some(busy), ..) => busy,
            (None, true, true) => "Connected",
            (None, true, false) => "Not Connected",
            (None, false, _) => "",
        };
        let row = adw::ActionRow::builder()
            .title(&device.name)
            .subtitle(status)
            .activatable(busy.is_none())
            .build();
        row.add_prefix(&Image::from_icon_name(&icon));
        if device.paired {
            let forget = Button::builder()
                .icon_name("user-trash-symbolic")
                .tooltip_text("Forget")
                .valign(Align::Center)
                .sensitive(busy.is_none())
                .build();
            forget.add_css_class("flat");
            let (weak, path) = (Rc::downgrade(self), device.path.clone());
            forget.connect_clicked(move |_| {
                if let Some(bluetooth) = weak.upgrade() {
                    glib::spawn_future_local(bluetooth.forget(path.clone()));
                }
            });
            row.add_suffix(&forget);
        }
        let (weak, device) = (Rc::downgrade(self), device.clone());
        row.connect_activated(move |_| {
            if let Some(bluetooth) = weak.upgrade() {
                glib::spawn_future_local(bluetooth.act(device.clone()));
            }
        });
        row
    }

    /// Pairs and connects a device nearby, or connects or disconnects a paired one.
    async fn act(self: Rc<Self>, device: Device) {
        let path = device.path.as_str();
        let busy = match (device.paired, device.connected) {
            (false, _) => "Pairing…",
            (true, false) => "Connecting…",
            (true, true) => "Disconnecting…",
        };
        self.busy.borrow_mut().insert(device.path.clone(), busy);
        self.render();
        let result = if !device.paired {
            match self.device_call(path, "Pair", "Couldn't pair").await {
                Ok(()) => {
                    // Trusted, so it may connect again by itself, like after waking up.
                    let trusted = true.to_variant();
                    set_property(&self.bus, path, DEVICE, "Trusted", trusted)
                        .await
                        .ok();
                    self.device_call(path, "Connect", "Couldn't connect").await
                }
                failed => failed,
            }
        } else if device.connected {
            self.device_call(path, "Disconnect", "Couldn't disconnect")
                .await
        } else {
            self.device_call(path, "Connect", "Couldn't connect").await
        };
        self.busy.borrow_mut().remove(path);
        if let Err(failed) = result {
            // Shown for a while.
            self.busy.borrow_mut().insert(device.path.clone(), failed);
            self.render();
            glib::timeout_future_seconds(4).await;
            self.busy.borrow_mut().remove(path);
        }
        self.render();
        self.reload_soon();
    }

    /// Calls a method of a device; if it fails, logs BlueZ's reason and returns `failed`.
    async fn device_call(
        &self,
        path: &str,
        method: &str,
        failed: &'static str,
    ) -> Result<(), &'static str> {
        match call(&self.bus, path, DEVICE, method, None).await {
            Ok(_) => Ok(()),
            Err(err) => {
                eprintln!("kestrel-settings: {method} {path}: {err}");
                Err(failed)
            }
        }
    }

    async fn forget(self: Rc<Self>, path: String) {
        let Some((adapter, _)) = self.state.borrow().adapter.clone() else {
            return;
        };
        let Ok(device) = ObjectPath::try_from(path) else {
            return;
        };
        let args = (device,).to_variant();
        if let Err(err) = call(&self.bus, &adapter, ADAPTER, "RemoveDevice", Some(args)).await {
            eprintln!("kestrel-settings: cannot forget the device: {err}");
        }
    }

    /// Looks for devices while the page shows and Bluetooth is on.
    fn scan(&self) {
        let adapter = self.state.borrow().adapter.clone();
        let want = self.shown.get() && adapter.as_ref().is_some_and(|(_, on)| *on);
        self.spinner.set_visible(want);
        if want == self.scanning.replace(want) {
            return;
        }
        let Some((path, _)) = adapter else {
            return;
        };
        let method = if want {
            "StartDiscovery"
        } else {
            "StopDiscovery"
        };
        let bus = self.bus.clone();
        glib::spawn_future_local(async move {
            // Stopping fails when BlueZ stopped by itself, as when the adapter turned off.
            if let Err(err) = call(&bus, &path, ADAPTER, method, None).await {
                eprintln!("kestrel-settings: {method}: {err}");
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(path: &str, interface: &str, properties: &[(&str, Variant)]) -> Variant {
        let properties: HashMap<String, Variant> = properties
            .iter()
            .map(|(name, value)| (name.to_string(), value.clone()))
            .collect();
        let interfaces = HashMap::from([(interface.to_string(), properties)]);
        (ObjectPath::try_from(path.to_string()).unwrap(), interfaces).to_variant()
    }

    #[test]
    fn state_keeps_the_first_adapters_named_or_paired_devices() {
        let objects = Variant::array_from_iter_with_type(
            &<(ObjectPath, HashMap<String, Properties>)>::static_variant_type(),
            [
                object(
                    "/org/bluez/hci1",
                    ADAPTER,
                    &[("Powered", true.to_variant())],
                ),
                object(
                    "/org/bluez/hci0",
                    ADAPTER,
                    &[("Powered", false.to_variant())],
                ),
                object(
                    "/org/bluez/hci0/dev_2",
                    DEVICE,
                    &[
                        ("Alias", "Speaker".to_variant()),
                        ("Name", "Speaker".to_variant()),
                    ],
                ),
                object(
                    "/org/bluez/hci0/dev_1",
                    DEVICE,
                    &[
                        ("Alias", "AirPods".to_variant()),
                        ("Paired", true.to_variant()),
                        ("Icon", "audio-headphones".to_variant()),
                    ],
                ),
                object(
                    "/org/bluez/hci0/dev_3",
                    DEVICE,
                    &[("Alias", "11-22-33".to_variant())],
                ),
                object(
                    "/org/bluez/hci1/dev_4",
                    DEVICE,
                    &[
                        ("Alias", "Other".to_variant()),
                        ("Name", "Other".to_variant()),
                    ],
                ),
            ],
        );
        let state = read_state(&objects);
        assert_eq!(state.adapter, Some(("/org/bluez/hci0".into(), false)));
        let names: Vec<_> = state.devices.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["AirPods", "Speaker"]);
        assert!(state.devices[0].paired);
        assert_eq!(state.devices[0].icon.as_deref(), Some("audio-headphones"));
    }
}
