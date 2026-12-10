//! Talking to Wayfire over its IPC socket, as the shell's parts do to place windows or to
//! follow the keyboard layout.

use std::io::{self, Read, Write};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::net::UnixStream;
use std::process::Command;

use serde_json::{Map, Value, json};

/// A connection to Wayfire's IPC socket: messages are a 32-bit little-endian length, then
/// JSON.
pub struct Ipc(UnixStream);

impl Ipc {
    pub fn connect() -> io::Result<Self> {
        let path = std::env::var_os("WAYFIRE_SOCKET")
            .ok_or_else(|| io::Error::other("WAYFIRE_SOCKET is not set"))?;
        Ok(Self(UnixStream::connect(path)?))
    }

    /// Calls a method and waits for its reply.
    pub fn call(&mut self, method: &str, data: Value) -> io::Result<Value> {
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

    /// Changes options of Wayfire's settings, named as in its config file: "section/option".
    ///
    /// Wayfire then applies all its settings again, which would set every display back to
    /// the mode and scale its settings hold, or their defaults; kestrel-display sets them
    /// with wlr-randr instead. So the ones the displays have now go in too.
    pub fn set_options(&mut self, mut options: Map<String, Value>) -> io::Result<()> {
        options.extend(displays()?);
        self.call("wayfire/set-config-options", Value::Object(options))
            .map(drop)
    }

    /// Waits for the next message: a reply, or an event on a connection that watches them.
    pub fn receive(&mut self) -> io::Result<Value> {
        let mut length = [0; 4];
        self.0.read_exact(&mut length)?;
        let mut message = vec![0; u32::from_le_bytes(length) as usize];
        self.0.read_exact(&mut message)?;
        serde_json::from_slice(&message).map_err(io::Error::other)
    }
}

/// For waiting on events without blocking.
impl AsFd for Ipc {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

/// Wayfire's options for the displays as they are now, from wlr-randr.
fn displays() -> io::Result<Map<String, Value>> {
    let output = Command::new("wlr-randr").arg("--json").output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "wlr-randr: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let displays: Value = serde_json::from_slice(&output.stdout).map_err(io::Error::other)?;
    Ok(options(&displays))
}

fn options(displays: &Value) -> Map<String, Value> {
    let mut options = Map::new();
    for display in displays.as_array().into_iter().flatten() {
        let Some(name) = display["name"].as_str() else {
            continue;
        };
        let mode = display["modes"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|mode| mode["current"] == true);
        let mode = match mode {
            _ if display["enabled"] == false => "off".to_owned(),
            Some(mode) => format!(
                "{}x{}@{}",
                mode["width"],
                mode["height"],
                // Wayfire counts refresh rates in mHz.
                (mode["refresh"].as_f64().unwrap_or_default() * 1000.0).round()
            ),
            None => continue,
        };
        let option = |key: &str| format!("output:{name}/{key}");
        options.insert(option("mode"), mode.into());
        options.insert(option("scale"), display["scale"].to_string().into());
        options.insert(
            option("position"),
            format!("{},{}", display["position"]["x"], display["position"]["y"]).into(),
        );
    }
    options
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn displays_keep_their_mode_scale_and_place() {
        let displays = json!([
            {
                "name": "DP-1", "enabled": true, "scale": 2.0,
                "position": { "x": 0, "y": 0 },
                "modes": [
                    { "width": 1920, "height": 1080, "refresh": 60.0, "current": false },
                    { "width": 3840, "height": 2160, "refresh": 59.997, "current": true },
                ],
            },
            {
                "name": "HDMI-A-1", "enabled": false, "scale": 1.0,
                "position": { "x": 1920, "y": 0 }, "modes": [],
            },
        ]);
        assert_eq!(
            Value::Object(options(&displays)),
            json!({
                "output:DP-1/mode": "3840x2160@59997",
                "output:DP-1/scale": "2.0",
                "output:DP-1/position": "0,0",
                "output:HDMI-A-1/mode": "off",
                "output:HDMI-A-1/scale": "1.0",
                "output:HDMI-A-1/position": "1920,0",
            })
        );
    }
}
