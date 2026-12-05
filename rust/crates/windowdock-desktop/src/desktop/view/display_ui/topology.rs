use std::{
    io,
    ptr::null_mut,
    time::{Duration, Instant},
};

use windowdock_layout::Rect;
use windowdock_profile::DisplayPlacement;
use windowdock_windows::{Monitor, monitors};
use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    UI::WindowsAndMessaging::*,
};

use crate::desktop::{view::Desktop, window_dpi};

const DISPLAY_SETTLE: Duration = Duration::from_millis(250);

#[derive(Default)]
pub(super) struct Topology {
    key: String,
    scan_after: Option<Instant>,
    pending_placement: bool,
    maximized: bool,
    previous: Option<DisplayPlacement>,
}

impl Topology {
    pub fn ready(&self) -> bool {
        !self.key.is_empty()
    }
}

impl Desktop {
    pub(in crate::desktop) fn initialize_workspace_displays(&mut self) -> Option<(Rect, bool)> {
        self.displays.topology.maximized = self.session.profile.settings.maximized;
        self.use_display_topology(monitors().ok()?);
        let placement = self.requested_placement()?;
        self.normal_bounds = Some(native_rect(placement.0));
        self.displays.topology.maximized = placement.1;
        self.displays.topology.pending_placement = false;
        Some(placement)
    }

    pub(in crate::desktop) fn update_workspace_displays(&mut self) {
        self.displays.topology.scan_after = Some(Instant::now() + DISPLAY_SETTLE);
    }

    pub(super) fn use_display_topology(&mut self, displays: Vec<Monitor>) -> bool {
        if displays.is_empty() || displays == self.displays.presentations.displays {
            return false;
        }
        self.cancel_external_layout();
        let keys: Vec<_> = displays
            .iter()
            .map(|monitor| monitor.layout_key(&displays))
            .collect();
        let name_key = if displays.len() == 1 {
            "DisplayProfiles.Laptop"
        } else {
            "DisplayProfiles.Dock"
        };
        let live = self.session.live.keys().cloned().collect();
        match self
            .session
            .profile
            .switch_display_layout(&keys, self.locale.get(name_key), &live)
        {
            Ok(true) => self.session.changed(),
            Ok(false) => {}
            Err(error) => self.set_status(error.to_string()),
        }
        self.displays.topology.key = topology_key(&displays);
        self.displays.topology.pending_placement = true;
        self.displays.topology.previous = None;
        self.displays.presentations.displays = displays;
        true
    }

    pub(super) fn poll_display_topology(&mut self) -> bool {
        let mut changed = false;
        if self
            .displays
            .topology
            .scan_after
            .is_some_and(|due| Instant::now() >= due)
        {
            if let Ok(displays) = monitors()
                && !displays.is_empty()
            {
                self.displays.topology.scan_after = None;
                changed = self.use_display_topology(displays);
            } else {
                self.displays.topology.scan_after = Some(Instant::now() + DISPLAY_SETTLE);
            }
        }
        // SAFETY: This queries the show state of the main HWND owned by our UI thread.
        if self.displays.topology.pending_placement && unsafe { IsIconic(self.window) } == 0 {
            self.displays.topology.pending_placement = false;
            if let Some((bounds, maximized)) = self.requested_placement() {
                if let Err(error) = self.position_main_for_display(bounds, maximized) {
                    self.set_status(error.to_string());
                }
                changed = true;
            }
        }
        changed
    }

    pub(in crate::desktop::view) fn record_display_geometry(&mut self) {
        let state = &self.displays.topology;
        if !state.ready() || state.scan_after.is_some() || state.pending_placement {
            return;
        }
        // SAFETY: These queries use the live main HWND on its UI thread.
        let (visible, maximized) = unsafe {
            (
                IsIconic(self.window) == 0 && IsWindowVisible(self.window) != 0,
                IsZoomed(self.window) != 0,
            )
        };
        if !visible {
            return;
        }
        self.displays.topology.maximized = maximized;
        let Some(bounds) = self.normal_bounds.map(layout_rect) else {
            return;
        };
        let Some(display) = closest_monitor(&self.displays.presentations.displays, bounds) else {
            return;
        };
        let placement = placement_for(display, &self.displays.topology.key, bounds, maximized);
        if self.displays.topology.previous.as_ref() == Some(&placement) {
            return;
        }
        match self
            .session
            .profile
            .settings
            .remember_display_placement(placement.clone())
        {
            Ok(changed) => {
                if changed {
                    self.session.changed();
                }
                self.displays.topology.previous = Some(placement);
            }
            Err(error) => self.set_status(error.to_string()),
        }
    }

    pub(in crate::desktop::view) fn last_visible_maximized(&self) -> bool {
        // SAFETY: IsIconic and IsZoomed use the live main HWND and return synchronous flags.
        unsafe {
            if IsIconic(self.window) != 0 {
                self.displays.topology.maximized
            } else {
                IsZoomed(self.window) != 0
            }
        }
    }

    fn requested_placement(&self) -> Option<(Rect, bool)> {
        let state = &self.displays.topology;
        let settings = &self.session.profile.settings;
        let displays = &self.displays.presentations.displays;
        let mut current = RECT::default();
        // SAFETY: Win32 writes our local structure. The main HWND exists at startup,
        // even while its initial position is still hidden.
        unsafe { GetWindowRect(self.window, &mut current) };
        let saved = settings.display_placement(&state.key);
        let bounds = if let Some(bounds) = self.normal_bounds {
            layout_rect(bounds)
        } else {
            let x = if settings.window_x == i32::MIN {
                current.left
            } else {
                settings.window_x
            };
            let y = if settings.window_y == i32::MIN {
                current.top
            } else {
                settings.window_y
            };
            Rect::new(x, y, settings.window_width, settings.window_height)
        };
        let display = saved
            .as_ref()
            .and_then(|saved| {
                displays
                    .iter()
                    .find(|monitor| monitor.placement_key() == saved.display)
            })
            .or_else(|| closest_monitor(displays, bounds))
            .or_else(|| closest_monitor(displays, layout_rect(current)))
            .or_else(|| displays.first())?;
        let placement =
            saved.unwrap_or_else(|| placement_for(display, &state.key, bounds, state.maximized));
        let work = display.work_area;
        placement
            .restore(
                Rect::new(work.x, work.y, work.width, work.height),
                monitor_scale(display),
            )
            .map(|bounds| (bounds, placement.maximized))
    }

    pub(super) fn position_main_for_display(
        &mut self,
        bounds: Rect,
        maximized: bool,
    ) -> io::Result<()> {
        // SAFETY: This uses validated work-area coordinates and mutates only our main HWND.
        // Reentrant window messages cannot borrow the Desktop. Synchronize after positioning.
        unsafe {
            if IsZoomed(self.window) != 0 {
                ShowWindow(self.window, SW_SHOWNOACTIVATE);
            }
            if SetWindowPos(
                self.window,
                null_mut(),
                bounds.x,
                bounds.y,
                bounds.width,
                bounds.height,
                SWP_NOZORDER | SWP_NOACTIVATE,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            self.normal_bounds = Some(native_rect(bounds));
            if maximized {
                ShowWindow(self.window, SW_SHOWMAXIMIZED);
            }
        }
        self.displays.topology.maximized = maximized;
        let dpi = window_dpi(self.window).max(96);
        if self.dpi != dpi {
            self.set_dpi(dpi);
        }
        Ok(())
    }
}

fn topology_key(displays: &[Monitor]) -> String {
    let mut keys: Vec<_> = displays
        .iter()
        .map(|monitor| {
            let primary = if monitor.primary { "True" } else { "False" };
            format!(
                "{}|{:.3}|{primary}",
                monitor.placement_key(),
                monitor_scale(monitor)
            )
        })
        .collect();
    keys.sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
    keys.join(";")
}

fn closest_monitor(displays: &[Monitor], bounds: Rect) -> Option<&Monitor> {
    displays
        .iter()
        .filter_map(|monitor| {
            let rect = monitor.bounds;
            let overlap =
                bounds.intersection(Rect::new(rect.x, rect.y, rect.width, rect.height))?;
            Some((
                i64::from(overlap.width) * i64::from(overlap.height),
                monitor.primary,
                monitor,
            ))
        })
        .max_by_key(|(area, primary, _)| (*area, *primary))
        .map(|(_, _, monitor)| monitor)
}

pub(super) fn main_monitor(displays: &[Monitor], window: HWND) -> Option<&Monitor> {
    let mut bounds = RECT::default();
    // SAFETY: The caller owns this main window and Win32 fills our local structure.
    let found = unsafe { GetWindowRect(window, &mut bounds) } != 0;
    found
        .then(|| closest_monitor(displays, layout_rect(bounds)))
        .flatten()
        .or_else(|| displays.first())
}

pub(super) fn monitor_scale(monitor: &Monitor) -> f64 {
    f64::from(monitor.dpi) / 96.0
}

fn placement_for(
    monitor: &Monitor,
    topology: &str,
    bounds: Rect,
    maximized: bool,
) -> DisplayPlacement {
    let scale = monitor_scale(monitor);
    let area = monitor.work_area;
    DisplayPlacement {
        topology: topology.to_owned(),
        display: monitor.placement_key(),
        left: f64::from(bounds.x.saturating_sub(area.x)) / scale,
        top: f64::from(bounds.y.saturating_sub(area.y)) / scale,
        width: f64::from(bounds.width) / scale,
        height: f64::from(bounds.height) / scale,
        maximized,
    }
}

fn layout_rect(bounds: RECT) -> Rect {
    Rect::new(
        bounds.left,
        bounds.top,
        bounds.right.saturating_sub(bounds.left),
        bounds.bottom.saturating_sub(bounds.top),
    )
}

fn native_rect(bounds: Rect) -> RECT {
    RECT {
        left: bounds.x,
        top: bounds.y,
        right: bounds.x.saturating_add(bounds.width),
        bottom: bounds.y.saturating_add(bounds.height),
    }
}
