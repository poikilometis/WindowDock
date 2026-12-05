use std::collections::HashMap;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};
use windows_sys::Win32::Foundation::{HWND, LPARAM};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::native::{
    ProcessHandle, WindowHandle, cloaked, long, ok, owner, top_level, window_class, window_pid_tid,
    window_title,
};

pub(crate) const CLAIM: *const u16 = windows_sys::w!("WindowDock.Rust.Claim");

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct WindowCandidate {
    pub handle: WindowHandle,
    pub process_id: u32,
    /// UTC ticks in the format used by WindowDock profile versions 1 to 4.
    pub process_start_ticks: u64,
    pub title: String,
    pub process_name: String,
    pub class_name: String,
    pub executable_path: String,
    pub is_terminal: bool,
    pub is_minimized: bool,
    pub(crate) thread_id: u32,
}

impl WindowCandidate {
    pub fn is_alive(&self) -> bool {
        let window = self.handle.hwnd();
        self.process_start_ticks != 0
            && window_pid_tid(window) == (self.process_id, self.thread_id)
            && window_class(window) == self.class_name
            && ProcessHandle::open(self.process_id)
                .and_then(|process| process.start_ticks())
                .is_ok_and(|ticks| ticks == self.process_start_ticks)
            && window_pid_tid(window) == (self.process_id, self.thread_id)
    }

    pub(crate) fn matches_claim(&self, token: usize) -> bool {
        window_pid_tid(self.handle.hwnd()) == (self.process_id, self.thread_id)
            && claim(self.handle.hwnd()) == token
    }
}

pub(crate) fn claim(window: HWND) -> usize {
    // SAFETY: this reads the named property as an opaque token which is never dereferenced.
    unsafe { GetPropW(window, CLAIM) as usize }
}

pub fn foreground_window() -> Option<WindowHandle> {
    // SAFETY: Win32 supplies an opaque HWND or null when no window is active.
    let handle = unsafe { GetForegroundWindow() };
    (!handle.is_null()).then_some(WindowHandle(handle as isize))
}

pub fn candidate_for(handle: WindowHandle, include_minimized: bool) -> Option<WindowCandidate> {
    collect(handle.hwnd(), include_minimized, &mut HashMap::new())
}

/// Discover eligible desktop windows in terminal-first, title order.
pub fn enumerate_windows(include_minimized: bool) -> io::Result<Vec<WindowCandidate>> {
    unsafe extern "system" fn remember(window: HWND, context: LPARAM) -> i32 {
        // SAFETY: EnumWindows runs synchronously. The argument points to this call's Vec and
        // the callback is its only accessor until EnumWindows returns.
        let windows = unsafe { &mut *(context as *mut Vec<HWND>) };
        windows.push(window);
        1
    }

    let mut windows: Vec<HWND> = Vec::new();
    // SAFETY: the vector is kept alive and Win32 does not retain the pointer.
    ok(unsafe { EnumWindows(Some(remember), (&mut windows as *mut Vec<HWND>) as LPARAM) })?;
    let mut processes = HashMap::new();
    let mut candidates: Vec<_> = windows
        .into_iter()
        .filter_map(|window| collect(window, include_minimized, &mut processes))
        .map(|candidate| {
            (
                candidate.process_name.to_lowercase(),
                candidate.title.to_lowercase(),
                candidate,
            )
        })
        .collect();
    candidates.sort_by(
        |(left_name, left_title, left), (right_name, right_title, right)| {
            right
                .is_terminal
                .cmp(&left.is_terminal)
                .then_with(|| left_name.cmp(right_name))
                .then_with(|| left_title.cmp(right_title))
                .then_with(|| left.handle.0.cmp(&right.handle.0))
        },
    );
    Ok(candidates
        .into_iter()
        .map(|(_, _, candidate)| candidate)
        .collect())
}

#[derive(Default)]
struct ProcessInfo {
    start_ticks: u64,
    path: String,
    name: String,
}

impl ProcessInfo {
    fn query(process_id: u32) -> Self {
        let Ok(process) = ProcessHandle::open(process_id) else {
            return Self {
                name: "Application".into(),
                ..Self::default()
            };
        };
        let path = process.executable_path().unwrap_or_default();
        let name = Path::new(&path)
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or("Application")
            .to_owned();
        let start_ticks = process.start_ticks().unwrap_or_default();
        Self {
            start_ticks,
            path,
            name,
        }
    }
}

fn collect(
    window: HWND,
    include_minimized: bool,
    cache: &mut HashMap<u32, ProcessInfo>,
) -> Option<WindowCandidate> {
    let (process_id, thread_id) = window_pid_tid(window);
    if process_id == 0
        || process_id == std::process::id()
        || thread_id == 0
        || !top_level(window)
        || claim(window) != 0
    {
        return None;
    }
    let original_owner = owner(window);
    // SAFETY: the queries accept opaque handles, and the optional owner is checked for null.
    let is_minimized = unsafe {
        if IsWindowVisible(window) == 0
            || !original_owner.is_null()
                && IsWindowVisible(original_owner) != 0
                && IsIconic(original_owner) == 0
                && long(original_owner, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW == 0
        {
            return None;
        }
        IsIconic(window) != 0
    };
    if !include_minimized && is_minimized || cloaked(window) {
        return None;
    }
    let class_name = window_class(window);
    if matches!(
        class_name.as_str(),
        "" | "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
    ) {
        return None;
    }
    let title = window_title(window);
    if title.trim().is_empty() {
        return None;
    }
    let process = cache
        .entry(process_id)
        .or_insert_with(|| ProcessInfo::query(process_id));
    let is_terminal = is_terminal(&class_name, &process.name);
    if !is_terminal && long(window, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW != 0 {
        return None;
    }
    Some(WindowCandidate {
        handle: WindowHandle(window as isize),
        process_id,
        thread_id,
        process_start_ticks: process.start_ticks,
        executable_path: process.path.clone(),
        process_name: process.name.clone(),
        title,
        class_name,
        is_terminal,
        is_minimized,
    })
}

fn is_terminal(class: &str, process: &str) -> bool {
    matches!(
        class,
        "ConsoleWindowClass" | "CASCADIA_HOSTING_WINDOW_CLASS"
    ) || process.to_ascii_lowercase().contains("terminal")
        || [
            "powershell",
            "pwsh",
            "cmd",
            "conhost",
            "wezterm-gui",
            "mintty",
        ]
        .iter()
        .any(|name| process.eq_ignore_ascii_case(name))
}
