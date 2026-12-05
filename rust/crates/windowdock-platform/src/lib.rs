//! Platform operations for live desktop windows.

use serde::{Deserialize, Serialize};
use std::io;

/// A live, backend-local identifier. Re-discover a window after restarting the backend.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct WindowId(pub u64);

/// Coordinates in the native coordinate space used by the backend.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Window {
    pub id: WindowId,
    pub title: String,
    pub process_id: Option<u32>,
    pub bounds: Rect,
    pub visible: bool,
}

/// Operations available in the active display session. A particular window may
/// still reject an otherwise supported operation.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize)]
pub struct Capabilities {
    pub discover: bool,
    pub dock: bool,
    pub arrange: bool,
    pub focus: bool,
    pub scroll: bool,
    pub clip: bool,
    pub transparency: bool,
    pub hotkeys: bool,
    pub restore: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    NotRequired,
    Granted,
    Required,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Hotkey {
    pub id: u32,
    pub key: char,
    pub control: bool,
    pub shift: bool,
    pub alt: bool,
    pub super_key: bool,
}

/// A connection to one live desktop session. A backend must validate native
/// identity before mutating a window and keep enough state to restore its own
/// changes. Opening a connection must not request interactive permission.
pub trait Backend {
    fn name(&self) -> &'static str;
    fn capabilities(&self) -> Capabilities;
    fn windows(&mut self) -> io::Result<Vec<Window>>;

    fn permission(&self) -> Permission {
        Permission::NotRequired
    }

    fn request_permission(&mut self) -> io::Result<()> {
        Err(unsupported("interactive permission request"))
    }

    fn focused(&mut self) -> io::Result<Option<WindowId>> {
        Err(unsupported("foreground window discovery"))
    }

    /// Places a top-level window in desktop coordinates.
    fn arrange(&mut self, _id: WindowId, _rect: Rect) -> io::Result<()> {
        Err(unsupported("arranging top-level windows"))
    }

    /// Creates or repositions a native board owned by the backend connection.
    fn dock_host(&mut self, _desktop_rect: Rect) -> io::Result<u64> {
        Err(unsupported("creating a native docking board"))
    }

    fn dock_host_open(&self) -> bool {
        false
    }

    /// Releases the native board after returning its remaining guests.
    fn close_dock_host(&mut self) -> io::Result<()> {
        Ok(())
    }

    /// Attaches a window to a host owned by WindowDock, in host-relative coordinates.
    fn dock(&mut self, _id: WindowId, _host: u64, _rect: Rect) -> io::Result<()> {
        Err(unsupported("embedding foreign windows"))
    }

    /// Attaches distinct windows to the board, attempting every placement before returning the
    /// first error.
    fn dock_windows(&mut self, host: u64, placements: &[(WindowId, Rect)]) -> io::Result<()> {
        let mut result = Ok(());
        for &(id, bounds) in placements {
            let outcome = self.dock(id, host, bounds);
            result = result.and(outcome);
        }
        result
    }

    fn poll_events(&mut self) -> io::Result<()> {
        Ok(())
    }

    fn focus(&mut self, _id: WindowId) -> io::Result<()> {
        Err(unsupported("focusing foreign windows"))
    }

    fn scroll(&mut self, _id: WindowId, _horizontal: i32, _vertical: i32) -> io::Result<()> {
        Err(unsupported("forwarding scroll events"))
    }

    fn clip(&mut self, _id: WindowId, _rect: Option<Rect>) -> io::Result<()> {
        Err(unsupported("clipping foreign windows"))
    }

    fn set_opacity(&mut self, _id: WindowId, _opacity: u8) -> io::Result<()> {
        Err(unsupported("changing foreign window opacity"))
    }

    fn register_hotkey(&mut self, _hotkey: Hotkey) -> io::Result<()> {
        Err(unsupported("registering global hotkeys"))
    }

    fn unregister_hotkey(&mut self, _id: u32) -> io::Result<()> {
        Err(unsupported("unregistering global hotkeys"))
    }

    fn poll_hotkeys(&mut self) -> io::Result<Vec<u32>> {
        Err(unsupported("polling global hotkeys"))
    }

    /// Restores placement and presentation changed by this connection.
    fn restore(&mut self, _id: WindowId) -> io::Result<()> {
        Err(unsupported("restoring a foreign window"))
    }
}

pub fn unsupported(operation: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        format!("This desktop backend does not support {operation}."),
    )
}
