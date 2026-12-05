//! Windows window discovery and native docking for WindowDock.
#![cfg(windows)]

mod backend;
mod catalog;
mod guardian;
mod hover;
mod native;
mod system;
mod virtual_desktop;

pub use backend::{DockHost, Placement};
pub use catalog::{WindowCandidate, candidate_for, enumerate_windows, foreground_window};
pub use guardian::{recover_orphans, run_guardian};
pub use native::{Rect, WindowHandle};
pub use system::{Monitor, Wakefulness, activate_external, monitors, place_external};
pub use virtual_desktop::{
    VirtualDesktopId, current_desktop_for, move_host_to_desktop, window_on_current_desktop,
};
