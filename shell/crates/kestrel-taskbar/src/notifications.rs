//! Notifications: the org.freedesktop.Notifications service apps send theirs to, shown as
//! banners in the top right corner of the screen, the newest on top. A banner leaves
//! after a few seconds, unless the pointer is on it. A click on it does what the app
//! offers by default, and its close button dismisses it.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gio_unix::DesktopAppInfo;
use gtk::prelude::*;
use gtk::{
    Align, Application, Box as GBox, Button, EventControllerMotion, GestureClick, Image, Label,
    Orientation, Overflow, Revealer, RevealerTransitionType, Window, gdk, gdk_pixbuf, gio, glib,
    pango,
};
use gtk4_layer_shell::{Edge, Layer, LayerShell};
use kestrel_style::TASKBAR_MARGIN;

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
const INTERFACE: &str = r#"
<node>
  <interface name="org.freedesktop.Notifications">
    <method name="GetCapabilities">
      <arg type="as" name="capabilities" direction="out"/>
    </method>
    <method name="Notify">
      <arg type="s" name="app_name" direction="in"/>
      <arg type="u" name="replaces_id" direction="in"/>
      <arg type="s" name="app_icon" direction="in"/>
      <arg type="s" name="summary" direction="in"/>
      <arg type="s" name="body" direction="in"/>
      <arg type="as" name="actions" direction="in"/>
      <arg type="a{sv}" name="hints" direction="in"/>
      <arg type="i" name="expire_timeout" direction="in"/>
      <arg type="u" name="id" direction="out"/>
    </method>
    <method name="CloseNotification">
      <arg type="u" name="id" direction="in"/>
    </method>
    <method name="GetServerInformation">
      <arg type="s" name="name" direction="out"/>
      <arg type="s" name="vendor" direction="out"/>
      <arg type="s" name="version" direction="out"/>
      <arg type="s" name="spec_version" direction="out"/>
    </method>
    <signal name="NotificationClosed">
      <arg type="u" name="id"/>
      <arg type="u" name="reason"/>
    </signal>
    <signal name="ActionInvoked">
      <arg type="u" name="id"/>
      <arg type="s" name="action_key"/>
    </signal>
  </interface>
</node>"#;
/// The version of the notification specification served.
const SPECIFICATION: &str = "1.2";
/// The action a click on the banner itself invokes.
const DEFAULT_ACTION: &str = "default";

/// How long a banner stays, unless its app says otherwise.
const STAYS: Duration = Duration::from_secs(5);
/// How many banners show at once; older ones make way for new ones.
const MOST: usize = 4;
const WIDTH: i32 = 340;
const ICON_SIZE: i32 = 40;
/// The most characters a line of text asks room for, so a long text wraps within the
/// banner's width rather than widen it.
const TEXT_CHARS: i32 = 24;
const SLIDE_MS: u32 = 200;

type Notification = (
    String,
    u32,
    String,
    String,
    String,
    Vec<String>,
    HashMap<String, glib::Variant>,
    i32,
);

/// Why a notification closed, as the specification numbers the reasons.
#[derive(Clone, Copy)]
enum Reason {
    Expired = 1,
    Dismissed = 2,
    Closed = 3,
}

struct Service {
    connection: gio::DBusConnection,
    window: Window,
    banners: GBox,
    shown: RefCell<Vec<Rc<Banner>>>,
    last_id: Cell<u32>,
}

struct Banner {
    id: u32,
    revealer: Revealer,
    icon: Image,
    summary: Label,
    body: Label,
    actions: GBox,
    has_default_action: Cell<bool>,
    /// How long it stays once the pointer is off it: None for until dismissed.
    stays: Cell<Option<Duration>>,
    leaving: RefCell<Option<glib::SourceId>>,
}

/// Starts taking the apps' notifications.
pub fn serve(app: &Application) {
    let Some(connection) = app.dbus_connection() else {
        return;
    };
    let info = gio::DBusNodeInfo::for_xml(INTERFACE)
        .ok()
        .and_then(|node| node.lookup_interface(NAME));
    let Some(info) = info else {
        return;
    };

    let banners = GBox::new(Orientation::Vertical, 0);
    let window = Window::builder().child(&banners).build();
    window.add_css_class("kestrel-notifications");
    window.init_layer_shell();
    // Over everything, a full screen window too.
    window.set_layer(Layer::Overlay);
    for edge in [Edge::Top, Edge::Right] {
        window.set_anchor(edge, true);
        window.set_margin(edge, TASKBAR_MARGIN);
    }

    let service = Rc::new(Service {
        connection: connection.clone(),
        window,
        banners,
        shown: RefCell::default(),
        last_id: Cell::new(0),
    });
    let registered = connection
        .register_object(PATH, &info)
        .method_call(move |_, _, _, _, method, parameters, invocation| {
            let reply = match method {
                "GetCapabilities" => Some((vec!["actions", "body"],).to_variant()),
                "GetServerInformation" => Some(
                    (
                        "Kestrel",
                        "Kestrel",
                        env!("CARGO_PKG_VERSION"),
                        SPECIFICATION,
                    )
                        .to_variant(),
                ),
                "Notify" => {
                    let id = parameters
                        .get::<Notification>()
                        .map_or(0, |notification| service.notify(notification));
                    Some((id,).to_variant())
                }
                "CloseNotification" => {
                    if let Some((id,)) = parameters.get::<(u32,)>() {
                        service.close(id, Reason::Closed);
                    }
                    None
                }
                _ => None,
            };
            invocation.return_value(reply.as_ref());
        })
        .build();
    if let Err(err) = registered {
        eprintln!("kestrel-taskbar: cannot serve {NAME}: {err}");
        return;
    }
    // Another notification service the user would rather run can take the name over.
    gio::bus_own_name_on_connection(
        &connection,
        NAME,
        gio::BusNameOwnerFlags::ALLOW_REPLACEMENT,
        |_, _| {},
        |_, _| {},
    );
}

impl Service {
    /// Shows a notification, in the banner it replaces if that one still shows, and
    /// returns its id.
    fn notify(self: &Rc<Self>, notification: Notification) -> u32 {
        let (_, replaces, app_icon, summary, body, actions, hints, timeout) = notification;
        let replaced = self
            .shown
            .borrow()
            .iter()
            .find(|banner| replaces != 0 && banner.id == replaces)
            .cloned();
        let banner = replaced.unwrap_or_else(|| {
            // Ids never are 0, not even after running out of numbers.
            let id = self.last_id.get().checked_add(1).unwrap_or(1);
            self.last_id.set(id);
            let banner = Banner::new(self, id);
            self.add(&banner);
            banner
        });

        banner.summary.set_text(&summary);
        banner.body.set_text(&body);
        banner.body.set_visible(!body.is_empty());
        banner.show_icon(&app_icon, &hints);
        banner.show_actions(self, &actions);
        // A critical notification stays until dismissed, and so does one asking to.
        let critical = hints.get("urgency").and_then(glib::Variant::get::<u8>) == Some(2);
        banner.stays.set(match timeout {
            _ if critical => None,
            0 => None,
            timeout if timeout > 0 => Some(Duration::from_millis(timeout as u64)),
            _ => Some(STAYS),
        });
        banner.leave_later(self);
        banner.id
    }

    fn add(&self, banner: &Rc<Banner>) {
        self.banners.prepend(&banner.revealer);
        self.shown.borrow_mut().push(Rc::clone(banner));
        self.window.set_visible(true);
        banner.revealer.set_reveal_child(true);
        let oldest = {
            let shown = self.shown.borrow();
            (shown.len() > MOST).then(|| shown[0].id)
        };
        if let Some(oldest) = oldest {
            self.close(oldest, Reason::Expired);
        }
    }

    /// Takes a banner away and tells its app why.
    fn close(&self, id: u32, reason: Reason) {
        let banner = {
            let mut shown = self.shown.borrow_mut();
            let Some(index) = shown.iter().position(|banner| banner.id == id) else {
                return;
            };
            shown.remove(index)
        };
        banner.stay();
        self.emit("NotificationClosed", &(id, reason as u32).to_variant());
        // The banner slides away, and the window goes with the last one.
        let (window, banners) = (self.window.clone(), self.banners.clone());
        banner
            .revealer
            .connect_child_revealed_notify(move |revealer| {
                banners.remove(revealer);
                if banners.first_child().is_none() {
                    window.set_visible(false);
                }
            });
        banner.revealer.set_reveal_child(false);
    }

    fn invoke(&self, id: u32, action: &str) {
        self.emit("ActionInvoked", &(id, action).to_variant());
        self.close(id, Reason::Dismissed);
    }

    fn emit(&self, signal: &str, parameters: &glib::Variant) {
        if let Err(err) = self
            .connection
            .emit_signal(None, PATH, NAME, signal, Some(parameters))
        {
            eprintln!("kestrel-taskbar: cannot tell apps about a notification: {err}");
        }
    }
}

impl Banner {
    fn new(service: &Rc<Service>, id: u32) -> Rc<Self> {
        let icon = Image::builder()
            .pixel_size(ICON_SIZE)
            .valign(Align::Start)
            .overflow(Overflow::Hidden)
            .build();
        icon.add_css_class("notification-icon");
        let summary = Label::builder()
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::End)
            .max_width_chars(TEXT_CHARS)
            .build();
        summary.add_css_class("notification-summary");
        let body = Label::builder()
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .lines(3)
            .ellipsize(pango::EllipsizeMode::End)
            .max_width_chars(TEXT_CHARS)
            .build();
        body.add_css_class("notification-body");
        let actions = GBox::new(Orientation::Horizontal, 6);
        actions.add_css_class("notification-actions");

        let text = GBox::new(Orientation::Vertical, 2);
        text.set_hexpand(true);
        text.set_valign(Align::Center);
        text.append(&summary);
        text.append(&body);
        text.append(&actions);
        let close = Button::builder()
            .icon_name("window-close-symbolic")
            .valign(Align::Start)
            .tooltip_text("Dismiss")
            .build();
        close.add_css_class("notification-close");

        let content = GBox::new(Orientation::Horizontal, 12);
        content.add_css_class("notification");
        content.set_width_request(WIDTH);
        content.append(&icon);
        content.append(&text);
        content.append(&close);
        let revealer = Revealer::builder()
            .transition_type(RevealerTransitionType::SlideDown)
            .transition_duration(SLIDE_MS)
            .child(&content)
            .build();

        let banner = Rc::new(Self {
            id,
            revealer,
            icon,
            summary,
            body,
            actions,
            has_default_action: Cell::new(false),
            stays: Cell::new(None),
            leaving: RefCell::default(),
        });

        let weak = Rc::downgrade(service);
        close.connect_clicked(move |_| {
            if let Some(service) = weak.upgrade() {
                service.close(id, Reason::Dismissed);
            }
        });
        let click = GestureClick::new();
        let (weak, clicked) = (Rc::downgrade(service), Rc::downgrade(&banner));
        click.connect_released(move |_, _, _, _| {
            if let (Some(service), Some(banner)) = (weak.upgrade(), clicked.upgrade()) {
                if banner.has_default_action.get() {
                    service.invoke(id, DEFAULT_ACTION);
                } else {
                    service.close(id, Reason::Dismissed);
                }
            }
        });
        content.add_controller(click);
        // It stays for as long as the pointer is on it.
        let hover = EventControllerMotion::new();
        let pointed = Rc::downgrade(&banner);
        hover.connect_enter(move |_, _, _| {
            if let Some(banner) = pointed.upgrade() {
                banner.stay();
            }
        });
        let (weak, left) = (Rc::downgrade(service), Rc::downgrade(&banner));
        hover.connect_leave(move |_| {
            if let (Some(service), Some(banner)) = (weak.upgrade(), left.upgrade()) {
                banner.leave_later(&service);
            }
        });
        content.add_controller(hover);
        banner
    }

    /// Keeps the banner from leaving on its own.
    fn stay(&self) {
        if let Some(leaving) = self.leaving.take() {
            leaving.remove();
        }
    }

    /// Lets the banner leave once it has stayed its time.
    fn leave_later(self: &Rc<Self>, service: &Rc<Service>) {
        self.stay();
        let Some(stays) = self.stays.get() else {
            return;
        };
        let (weak, banner) = (Rc::downgrade(service), Rc::downgrade(self));
        let leaving = glib::timeout_add_local_once(stays, move || {
            if let (Some(service), Some(banner)) = (weak.upgrade(), banner.upgrade()) {
                // The timer is over: there is nothing left of it to stop.
                banner.leaving.take();
                service.close(banner.id, Reason::Expired);
            }
        });
        self.leaving.replace(Some(leaving));
    }

    /// Shows the notification's picture: the one it brings, or else its app's icon.
    fn show_icon(&self, app_icon: &str, hints: &HashMap<String, glib::Variant>) {
        let hint = |name: &str| hints.get(name).and_then(glib::Variant::get::<String>);
        let picture = hints.get("image-data").and_then(picture);
        let named = hint("image-path").or_else(|| Some(app_icon.to_owned()));
        let app = hint("desktop-entry")
            .and_then(|id| DesktopAppInfo::new(&format!("{id}.desktop")))
            .and_then(|app| app.icon());
        match (picture, named.filter(|name| !name.is_empty()), app) {
            (Some(picture), _, _) => self.icon.set_paintable(Some(&picture)),
            // A file's path or address, or else an icon's name.
            (None, Some(name), _) if name.contains('/') => {
                let file = gio::File::for_commandline_arg(&name);
                self.icon.set_from_file(file.path());
            }
            (None, Some(name), _) => self.icon.set_icon_name(Some(&name)),
            (None, None, Some(app)) => self.icon.set_from_gicon(&app),
            (None, None, None) => self.icon.clear(),
        }
        self.icon
            .set_visible(self.icon.storage_type() != gtk::ImageType::Empty);
    }

    /// Shows the notification's actions, which come as their keys and labels in turn. The
    /// default one is the click on the banner; the others are buttons.
    fn show_actions(&self, service: &Rc<Service>, actions: &[String]) {
        while let Some(button) = self.actions.first_child() {
            self.actions.remove(&button);
        }
        self.has_default_action.set(false);
        for [key, label] in actions.as_chunks::<2>().0 {
            if key == DEFAULT_ACTION {
                self.has_default_action.set(true);
                continue;
            }
            let key = key.clone();
            let button = Button::with_label(label);
            button.add_css_class("notification-action");
            let (weak, id) = (Rc::downgrade(service), self.id);
            button.connect_clicked(move |_| {
                if let Some(service) = weak.upgrade() {
                    service.invoke(id, &key);
                }
            });
            self.actions.append(&button);
        }
        self.actions
            .set_visible(self.actions.first_child().is_some());
    }
}

/// A picture sent with a notification as raw pixels: its width, height, row length, whether
/// it has transparency, bits per sample, channels and the pixels.
fn picture(data: &glib::Variant) -> Option<gdk::Texture> {
    let (width, height, row, has_alpha, bits, _, pixels) =
        data.get::<(i32, i32, i32, bool, i32, i32, Vec<u8>)>()?;
    let pixbuf = gdk_pixbuf::Pixbuf::from_bytes(
        &glib::Bytes::from_owned(pixels),
        gdk_pixbuf::Colorspace::Rgb,
        has_alpha,
        bits,
        width,
        height,
        row,
    );
    Some(gdk::Texture::for_pixbuf(&pixbuf))
}
