use std::{
    io,
    mem::size_of,
    time::{Duration, Instant},
};

use windowdock_windows::{WindowCandidate, WindowHandle, candidate_for};
use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Gdi::ClientToScreen,
    UI::{
        Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON},
        WindowsAndMessaging::{
            GUI_INMOVESIZE, GUITHREADINFO, GetClientRect, GetCursorPos, GetGUIThreadInfo,
            GetSystemMetrics, IsIconic, IsWindowVisible, KillTimer, SM_SWAPBUTTON, SetTimer,
        },
    },
};

use crate::desktop::{
    session::{Destination, RuleDecision, evaluate_rules},
    view::Desktop,
};

pub(in crate::desktop) const MAGNET_TIMER: usize = 7;
const POLL_INTERVAL: u32 = 45;
const MAX_SAMPLE_AGE: Duration = Duration::from_millis(250);

pub(in crate::desktop) struct Magnet {
    host: HWND,
    active: bool,
    moving: Option<WindowHandle>,
    observed: Option<(WindowCandidate, Instant)>,
}

impl Magnet {
    pub fn new(host: HWND) -> Self {
        Self {
            host,
            active: false,
            moving: None,
            observed: None,
        }
    }

    pub fn set(&mut self, enable: bool) -> io::Result<()> {
        if self.active == enable {
            return Ok(());
        }
        self.observed.take();
        self.moving = None;
        // SAFETY: this timer is assigned exclusively to the host on its UI thread.
        unsafe {
            if enable {
                if SetTimer(self.host, MAGNET_TIMER, POLL_INTERVAL, None) == 0 {
                    return Err(io::Error::last_os_error());
                }
            } else {
                KillTimer(self.host, MAGNET_TIMER);
            }
        }
        self.active = enable;
        Ok(())
    }

    fn drop_candidate(&mut self, header_height: i32) -> Option<WindowCandidate> {
        if !self.active {
            return None;
        }
        let Some((moving, pressed)) = sample() else {
            self.moving = None;
            self.observed.take();
            return None;
        };
        if let Some(window) = moving {
            if self.moving != moving {
                self.moving = moving;
                self.observed = pressed
                    .then(|| candidate_for(window, false))
                    .flatten()
                    .map(|candidate| (candidate, Instant::now()));
            } else if let Some((_, last_sample)) = self.observed.as_mut() {
                *last_sample = Instant::now();
            }
            return None;
        }
        self.moving = None;
        let (original, observed) = self.observed.take()?;
        if pressed
            || observed.elapsed() > MAX_SAMPLE_AGE
            || !pointer_in_workspace(self.host, header_height)
            || !original.is_alive()
        {
            return None;
        }
        candidate_for(original.handle, false).filter(|live| {
            live.process_id == original.process_id
                && live.process_start_ticks == original.process_start_ticks
                && live.class_name == original.class_name
        })
    }
}

impl Drop for Magnet {
    fn drop(&mut self) {
        let _ = self.set(false);
    }
}

/// Poll only during opt-in magnet mode. The GUI thread identifies Windows'
/// active move loop. Mouse drags and keyboard move commands remain distinct.
fn sample() -> Option<(Option<WindowHandle>, bool)> {
    let mut information = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..GUITHREADINFO::default()
    };
    // SAFETY: the foreground GUI thread is queried through writable local storage.
    unsafe {
        if GetGUIThreadInfo(0, &mut information) == 0 {
            return None;
        }
        let physical_button = if GetSystemMetrics(SM_SWAPBUTTON) != 0 {
            VK_RBUTTON
        } else {
            VK_LBUTTON
        };
        let pressed = GetAsyncKeyState(i32::from(physical_button)) < 0;
        let moving = (information.flags & GUI_INMOVESIZE != 0
            && !information.hwndMoveSize.is_null())
        .then_some(WindowHandle(information.hwndMoveSize as isize));
        Some((moving, pressed))
    }
}

fn pointer_in_workspace(host: HWND, header_height: i32) -> bool {
    let mut cursor = POINT::default();
    let mut origin = POINT::default();
    let mut client = RECT::default();
    // SAFETY: this queries the live host and copies Win32 geometry into local structures.
    unsafe {
        IsIconic(host) == 0
            && IsWindowVisible(host) != 0
            && GetClientRect(host, &mut client) != 0
            && ClientToScreen(host, &mut origin) != 0
            && GetCursorPos(&mut cursor) != 0
            && cursor.x >= origin.x
            && cursor.x < origin.x.saturating_add(client.right)
            && cursor.y >= origin.y.saturating_add(header_height)
            && cursor.y < origin.y.saturating_add(client.bottom)
    }
}

impl Desktop {
    pub(in crate::desktop) fn poll_magnet(&mut self) {
        let result = self.capture_dropped_window();
        self.finish_capture(result);
    }

    fn capture_dropped_window(&mut self) -> io::Result<bool> {
        let Some(candidate) = self
            .magnet
            .drop_candidate(super::super::scaled(self.dpi, 39))
        else {
            return Ok(false);
        };
        let workspace = self.session.profile.settings.selected_workspace.clone();
        if !self.session.can_capture(&candidate)
            || self.session.available_slot(&workspace, None).is_none()
        {
            return Ok(false);
        }
        let windows = self.session.catalog_including_minimized(true)?;
        let signals = self.capture_signals();
        let folder = self.session.directory_for(&candidate, &windows, &signals);
        let rules = self.session.rules();
        let linked = match evaluate_rules(&rules, &candidate, folder.as_deref()) {
            RuleDecision::Excluded(rule) => {
                self.set_status(
                    self.locale
                        .get("ForegroundCapture.Excluded")
                        .replace("{0}", &rule.name),
                );
                return Ok(false);
            }
            RuleDecision::Capture(rule) => rule.link,
            RuleDecision::None => false,
        };
        let frame = self
            .session
            .checkpoint(self.locale.get("WorkspaceSession.AddWindow"));
        self.session
            .attach_with(&candidate, &workspace, Destination::Exact, linked, folder)?;
        self.session.record(frame);
        Ok(true)
    }
}
