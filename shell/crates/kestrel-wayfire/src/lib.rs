//! Talking to Wayfire over its IPC socket, as the shell's parts do to place windows or to
//! follow the keyboard layout.

use std::io::{self, Read, Write};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::net::UnixStream;

use serde_json::{Value, json};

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
