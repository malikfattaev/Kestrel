//! Open windows, tracked through the wlr foreign toplevel protocol, so the taskbar can mark
//! running and focused apps, switch to an app's window or minimize it as on Windows, and
//! have windows minimize into their app's button.

use std::cell::RefCell;
use std::os::fd::{AsFd, AsRawFd};
use std::rc::Rc;

use gdk4_wayland::prelude::*;
use gdk4_wayland::{WaylandDisplay, WaylandSurface};
use gtk::glib::{ControlFlow, IOCondition};
use gtk::prelude::*;
use wayland_client::backend::WaylandError;
use wayland_client::protocol::{wl_registry, wl_seat::WlSeat};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, event_created_child};
use wayland_protocols_wlr::foreign_toplevel::v1::client::{
    zwlr_foreign_toplevel_handle_v1::{self, ZwlrForeignToplevelHandleV1},
    zwlr_foreign_toplevel_manager_v1::{self, ZwlrForeignToplevelManagerV1},
};

const MANAGER_VERSION: u32 = 3;
const SEAT_VERSION: u32 = 1;

type Listener = Box<dyn Fn(&Windows)>;

pub struct Windows {
    connection: Connection,
    queue: RefCell<EventQueue<State>>,
    state: RefCell<State>,
    listeners: RefCell<Vec<Listener>>,
}

#[derive(Default)]
struct State {
    seat: Option<WlSeat>,
    windows: Vec<Window>,
    /// Counts focus changes, to find the window an app was last used in.
    focus_count: u64,
    /// Set when a window opened, closed, got its app id or focus since the last dispatch.
    changed: bool,
}

struct Window {
    handle: ZwlrForeignToplevelHandleV1,
    app_id: String,
    activated: bool,
    /// `focus_count` when the window last got focus.
    focused_at: u64,
}

impl Windows {
    /// Connects to the compositor; None if it does not offer the protocol.
    ///
    /// Shares GTK's connection: minimize targets are rectangles on the taskbar's surface,
    /// which belongs to it.
    pub fn connect() -> Option<Rc<Self>> {
        let display = gtk::gdk::Display::default()?
            .downcast::<WaylandDisplay>()
            .ok()?;
        let connection = Connection::from_backend(display.wl_display()?.backend().upgrade()?);
        let mut queue = connection.new_event_queue();
        connection.display().get_registry(&queue.handle(), ());

        let mut state = State::default();
        // First roundtrip binds the globals, the second receives the open windows.
        queue.roundtrip(&mut state).ok()?;
        state.seat.as_ref()?;
        queue.roundtrip(&mut state).ok()?;

        let windows = Rc::new(Self {
            connection,
            queue: RefCell::new(queue),
            state: RefCell::new(state),
            listeners: RefCell::default(),
        });

        let fd = windows.connection.as_fd().as_raw_fd();
        let weak = Rc::downgrade(&windows);
        glib_unix::unix_fd_add_local(fd, IOCondition::IN, move |_, _| match weak.upgrade() {
            Some(windows) => windows.dispatch(),
            None => ControlFlow::Break,
        });
        Some(windows)
    }

    /// Calls `listener` whenever windows open, close or change focus.
    pub fn connect_changed(&self, listener: impl Fn(&Windows) + 'static) {
        self.listeners.borrow_mut().push(Box::new(listener));
    }

    /// Whether the app has an open window.
    pub fn is_open(&self, matches: impl Fn(&str) -> bool) -> bool {
        self.state
            .borrow()
            .windows
            .iter()
            .any(|w| matches(&w.app_id))
    }

    /// App ids of the open windows, each once, in the order the apps opened.
    pub fn app_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = Vec::new();
        for window in &self.state.borrow().windows {
            if !window.app_id.is_empty() && !ids.contains(&window.app_id) {
                ids.push(window.app_id.clone());
            }
        }
        ids
    }

    /// Whether the focused window belongs to the app.
    pub fn is_active(&self, matches: impl Fn(&str) -> bool) -> bool {
        self.state
            .borrow()
            .windows
            .iter()
            .any(|w| w.activated && matches(&w.app_id))
    }

    /// Minimizes the app's focused window; otherwise focuses the window the app was last
    /// used in, restoring it if minimized. Returns false if the app has no open window.
    pub fn toggle(&self, matches: impl Fn(&str) -> bool) -> bool {
        let state = self.state.borrow();
        let Some(seat) = &state.seat else {
            return false;
        };
        let windows = state.windows.iter().filter(|w| matches(&w.app_id));
        if let Some(active) = windows.clone().find(|w| w.activated) {
            active.handle.set_minimized();
        } else if let Some(last) = windows.max_by_key(|w| w.focused_at) {
            last.handle.activate(seat);
        } else {
            return false;
        }
        if let Err(err) = self.connection.flush() {
            eprintln!("kestrel-taskbar: wayland flush failed: {err}");
        }
        true
    }

    /// Makes the app's windows minimize into `widget`, such as its taskbar button.
    pub fn minimize_into(&self, widget: &impl IsA<gtk::Widget>, matches: impl Fn(&str) -> bool) {
        let Some(native) = widget.native() else {
            return;
        };
        let Some(surface) = native
            .surface()
            .and_downcast::<WaylandSurface>()
            .and_then(|surface| surface.wl_surface())
        else {
            return;
        };
        let Some(bounds) = widget.compute_bounds(&native) else {
            return;
        };
        let (offset_x, offset_y) = native.surface_transform();
        for window in self.state.borrow().windows.iter() {
            if matches(&window.app_id) {
                window.handle.set_rectangle(
                    &surface,
                    (f64::from(bounds.x()) + offset_x).round() as i32,
                    (f64::from(bounds.y()) + offset_y).round() as i32,
                    bounds.width().round() as i32,
                    bounds.height().round() as i32,
                );
            }
        }
        if let Err(err) = self.connection.flush() {
            eprintln!("kestrel-taskbar: wayland flush failed: {err}");
        }
    }

    fn dispatch(&self) -> ControlFlow {
        let mut queue = self.queue.borrow_mut();
        // GTK reads the shared socket too, often first; then the events already wait in
        // this queue and there is nothing left to read.
        if let Some(guard) = queue.prepare_read() {
            match guard.read() {
                Ok(_) => {}
                Err(WaylandError::Io(err)) if err.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(err) => {
                    eprintln!("kestrel-taskbar: lost the window list: {err}");
                    return ControlFlow::Break;
                }
            }
        }
        if let Err(err) = queue.dispatch_pending(&mut self.state.borrow_mut()) {
            eprintln!("kestrel-taskbar: lost the window list: {err}");
            return ControlFlow::Break;
        }
        let _ = self.connection.flush();
        drop(queue);

        if std::mem::take(&mut self.state.borrow_mut().changed) {
            for listener in self.listeners.borrow().iter() {
                listener(self);
            }
        }
        ControlFlow::Continue
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        else {
            return;
        };
        if interface == WlSeat::interface().name && state.seat.is_none() {
            state.seat = Some(registry.bind(name, version.min(SEAT_VERSION), qh, ()));
        } else if interface == ZwlrForeignToplevelManagerV1::interface().name {
            registry.bind::<ZwlrForeignToplevelManagerV1, _, _>(
                name,
                version.min(MANAGER_VERSION),
                qh,
                (),
            );
        }
    }
}

impl Dispatch<WlSeat, ()> for State {
    fn event(
        _: &mut Self,
        _: &WlSeat,
        _: <WlSeat as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrForeignToplevelManagerV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ZwlrForeignToplevelManagerV1,
        event: zwlr_foreign_toplevel_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_foreign_toplevel_manager_v1::Event::Toplevel { toplevel } = event {
            state.windows.push(Window {
                handle: toplevel,
                app_id: String::new(),
                activated: false,
                focused_at: 0,
            });
        }
    }

    event_created_child!(State, ZwlrForeignToplevelManagerV1, [
        zwlr_foreign_toplevel_manager_v1::EVT_TOPLEVEL_OPCODE => (ZwlrForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ZwlrForeignToplevelHandleV1, ()> for State {
    fn event(
        state: &mut Self,
        handle: &ZwlrForeignToplevelHandleV1,
        event: zwlr_foreign_toplevel_handle_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_foreign_toplevel_handle_v1::Event::AppId { app_id } => {
                if let Some(window) = state.windows.iter_mut().find(|w| &w.handle == handle) {
                    window.app_id = app_id;
                    state.changed = true;
                }
            }
            zwlr_foreign_toplevel_handle_v1::Event::State { state: flags } => {
                let activated = flags.as_chunks::<4>().0.iter().any(|flag| {
                    u32::from_ne_bytes(*flag)
                        == zwlr_foreign_toplevel_handle_v1::State::Activated as u32
                });
                if let Some(window) = state.windows.iter_mut().find(|w| &w.handle == handle)
                    && window.activated != activated
                {
                    window.activated = activated;
                    if activated {
                        state.focus_count += 1;
                        window.focused_at = state.focus_count;
                    }
                    state.changed = true;
                }
            }
            zwlr_foreign_toplevel_handle_v1::Event::Closed => {
                state.windows.retain(|w| &w.handle != handle);
                state.changed = true;
                handle.destroy();
            }
            _ => {}
        }
    }
}
