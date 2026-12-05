//! Windows window discovery and native docking for WindowDock.
#![cfg(windows)]

mod backend;
mod catalog;
mod console;
mod diagnostics;
mod external;
mod guardian;
mod hover;
mod native;
mod system;
mod terminal;
mod terminal_layout;
mod terminal_uia;
mod virtual_desktop;

pub use backend::{DockHost, Placement};
pub use catalog::{WindowCandidate, candidate_for, enumerate_windows, foreground_window};
pub use diagnostics::diagnostics_cli;
pub use external::{ExternalMove, ExternalPlacement, place_external};
pub use guardian::{recover_orphans, run_guardian};
pub use native::{Rect, WindowHandle};
pub use system::{Monitor, Wakefulness, activate_external, monitors};
pub use terminal::{
    TerminalKind, TerminalWindow, focus_terminal_pane, read_terminal_history, terminal_cli,
    terminal_single_pane, terminal_tabs,
};
pub use terminal_layout::{
    enable_terminal_layout, reopen_terminal_layout, terminal_settings_files,
};
pub use virtual_desktop::{
    VirtualDesktopId, current_desktop_for, move_host_to_desktop, window_on_current_desktop,
};
