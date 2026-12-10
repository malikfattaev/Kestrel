//! Kestrel window placement: every new app window opens at the same default size, centered,
//! even if the app asks for another size or to reopen maximized. Dialogs, and other windows
//! with a size limit, keep their own size; Wayfire centers them.
//!
//! Wayfire holds a new window back until this helper has placed it (ipc-rules
//! "view-pre-map"), so the window never shows at another size first.

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::process::ExitCode;

use serde_json::{Value, json};

/// The default window size, in logical pixels. 960x600 leaves room for the taskbar even on
/// a 1280x720 screen.
const WIDTH: f64 = 960.0;
const HEIGHT: f64 = 600.0;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("kestrel-placement: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> io::Result<()> {
    // Events and requests on separate connections, so replies never mix with events.
    let mut events = Ipc::connect()?;
    let mut requests = Ipc::connect()?;
    events.call(
        "window-rules/events/watch",
        json!({ "events": ["view-pre-map"] }),
    )?;
    loop {
        let event = events.receive()?;
        let view = &event["view"];
        let Some(id) = view["id"].as_u64() else {
            continue;
        };
        if let Err(err) = place(&mut requests, view) {
            eprintln!("kestrel-placement: cannot place window {id}: {err}");
        }
        // The window shows only once released, so release it even if placing failed.
        requests.call("window-rules/unblock-map", json!({ "id": id }))?;
    }
}

/// Gives an app window the default size in the middle of its screen's free area.
fn place(ipc: &mut Ipc, view: &Value) -> io::Result<()> {
    let has_max_size = ["width", "height"]
        .iter()
        .any(|side| view["max-size"][side].as_f64().unwrap_or(0.0) > 0.0);
    if view["type"] != "toplevel" || view["parent"].as_i64() != Some(-1) || has_max_size {
        return Ok(());
    }
    let output = ipc.call(
        "window-rules/output-info",
        json!({ "id": view["output-id"] }),
    )?;
    let area = &output["workarea"];
    // Wayfire writes sizes as JSON numbers, with or without a fraction.
    let (Some(area_x), Some(area_y), Some(area_width), Some(area_height)) = (
        area["x"].as_f64(),
        area["y"].as_f64(),
        area["width"].as_f64(),
        area["height"].as_f64(),
    ) else {
        return Err(io::Error::other("the screen has no work area"));
    };
    let min_width = view["min-size"]["width"].as_f64().unwrap_or(0.0);
    let min_height = view["min-size"]["height"].as_f64().unwrap_or(0.0);
    let width = WIDTH.max(min_width).min(area_width);
    let height = HEIGHT.max(min_height).min(area_height);
    ipc.call(
        "window-rules/configure-view",
        json!({
            "id": view["id"],
            // Not maximized or snapped, even if the app reopens that way.
            "tiled-edges": 0,
            "geometry": {
                "x": (area_x + (area_width - width) / 2.0).round() as i64,
                "y": (area_y + (area_height - height) / 2.0).round() as i64,
                "width": width.round() as i64,
                "height": height.round() as i64,
            },
        }),
    )?;
    Ok(())
}

/// A connection to Wayfire's IPC socket: messages are a 32-bit little-endian length, then
/// JSON.
struct Ipc(UnixStream);

impl Ipc {
    fn connect() -> io::Result<Self> {
        let path = std::env::var_os("WAYFIRE_SOCKET")
            .ok_or_else(|| io::Error::other("WAYFIRE_SOCKET is not set"))?;
        Ok(Self(UnixStream::connect(path)?))
    }

    fn call(&mut self, method: &str, data: Value) -> io::Result<Value> {
        let request = json!({ "method": method, "data": data }).to_string();
        let length = u32::try_from(request.len()).map_err(io::Error::other)?;
        self.0.write_all(&length.to_le_bytes())?;
        self.0.write_all(request.as_bytes())?;
        let reply = self.receive()?;
        match reply.get("error") {
            Some(error) => Err(io::Error::other(format!("{method}: {error}"))),
            None => Ok(reply),
        }
    }

    fn receive(&mut self) -> io::Result<Value> {
        let mut length = [0; 4];
        self.0.read_exact(&mut length)?;
        let mut message = vec![0; u32::from_le_bytes(length) as usize];
        self.0.read_exact(&mut message)?;
        serde_json::from_slice(&message).map_err(io::Error::other)
    }
}
