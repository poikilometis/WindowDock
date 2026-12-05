//! Linux implementations of the platform window-management interface.
#![cfg(target_os = "linux")]

mod sway;
mod x11;

use std::{env, io};
use windowdock_platform::Backend;

/// Connects to the user's desktop without attempting to control Wayland through XWayland.
pub fn connect() -> io::Result<Box<dyn Backend>> {
    let wayland = wayland_session();
    if let Some(socket) = env::var_os("SWAYSOCK").filter(|socket| !socket.is_empty()) {
        return sway::Sway::connect(socket.as_ref()).map(|backend| Box::new(backend) as _);
    }
    if wayland {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Native Wayland window control is available in Sway with SWAYSOCK set.",
        ));
    }
    connect_x11()
}

/// Connects explicitly to an X11 server. Embedding stays disabled on XWayland.
pub fn connect_x11() -> io::Result<Box<dyn Backend>> {
    x11::X11::connect().map(|backend| Box::new(backend) as _)
}

fn wayland_session() -> bool {
    env::var_os("WAYLAND_DISPLAY").is_some_and(|display| !display.is_empty())
        || env::var_os("XDG_SESSION_TYPE").is_some_and(|session| session == "wayland")
}

fn unavailable() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        "The selected window is no longer available.",
    )
}

fn process_start(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (_, after_name) = stat.rsplit_once(") ")?;
    after_name.split_ascii_whitespace().nth(19)?.parse().ok()
}
