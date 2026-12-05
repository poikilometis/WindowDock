use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, RandomState};
use std::io::{self, ErrorKind};
use std::marker::PhantomData;
use std::path::Path;
use std::ptr::null_mut;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{IsWindowEnabled, SetFocus};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::catalog::{CLAIM, WindowCandidate, claim};
use crate::guardian::Guardian;
use crate::hover::{HoverTarget, HoverWheel};
use crate::native::{
    Rect, Region, WindowHandle, frame_redraw, full_screen, long, ok, owner, set_long, top_level,
    window_pid_tid, window_rect, window_title,
};

const POSITION_FLAGS: u32 = SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOACTIVATE | SWP_NOSENDCHANGING;
const VISIBILITY_FLAGS: u32 = SWP_NOOWNERZORDER | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE;
const AUDIT_INTERVAL: Duration = Duration::from_millis(850);

static NEXT_CLAIM: AtomicUsize = AtomicUsize::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placement {
    pub window: WindowHandle,
    pub bounds: Rect,
    /// Optional viewport in screen pixels. Clipping preserves the window's layout size.
    pub clip: Option<Rect>,
}

impl Placement {
    fn visible_area(self) -> Option<Rect> {
        let visible = self
            .clip
            .unwrap_or(self.bounds)
            .local_intersection(self.bounds)?;
        Some(Rect {
            x: self.bounds.x + visible.x,
            y: self.bounds.y + visible.y,
            ..visible
        })
    }
}

/// Owns the restoration record for each foreign window attached to one UI host.
///
/// Drop the backend before destroying the native host. Windows remain top-level,
/// with their original window procedure, child controls, and process lifetime.
pub struct DockHost {
    host: WindowHandle,
    windows: HashMap<WindowHandle, Docked>,
    workspace_hosts: HashSet<WindowHandle>,
    last_audit: HashMap<WindowHandle, Instant>,
    hover: Option<HoverWheel>,
    guardian: Option<Guardian>,
    _ui_thread: PhantomData<Rc<()>>,
}

impl DockHost {
    pub fn new(host: WindowHandle) -> io::Result<Self> {
        require_local_host(host)?;
        Ok(Self {
            host,
            windows: HashMap::new(),
            workspace_hosts: HashSet::new(),
            last_audit: HashMap::new(),
            hover: None,
            guardian: None,
            _ui_thread: PhantomData,
        })
    }

    /// Create a host with a recovery journal in the active profile and a crash guard.
    pub fn with_guardian(host: WindowHandle, profile_directory: &Path) -> io::Result<Self> {
        let mut backend = Self::new(host)?;
        backend.guardian = Some(Guardian::new(profile_directory)?);
        Ok(backend)
    }

    pub fn register_workspace_host(&mut self, host: WindowHandle) -> io::Result<()> {
        require_local_host(host)?;
        if host != self.host {
            self.workspace_hosts.insert(host);
        }
        Ok(())
    }

    /// Return the detached workspace's windows to the main host before destroying it.
    pub fn release_workspace_host(&mut self, host: WindowHandle) -> io::Result<()> {
        if !self.workspace_hosts.contains(&host) {
            return Ok(());
        }
        let windows: Vec<_> = self
            .windows
            .values()
            .filter(|record| record.dock_host == host)
            .map(|record| record.candidate.handle)
            .collect();
        if windows.iter().any(|window| hung(window.hwnd())) {
            return Err(hung_error());
        }
        for window in windows {
            if self.is_alive(window) {
                self.set_workspace_host(window, self.host)?;
            } else {
                self.release(window)?;
            }
        }
        self.workspace_hosts.remove(&host);
        self.last_audit.remove(&host);
        Ok(())
    }

    pub fn set_workspace_host(
        &mut self,
        window: WindowHandle,
        new_host: WindowHandle,
    ) -> io::Result<()> {
        if !self.has_host(new_host) {
            return Err(io::Error::new(
                ErrorKind::NotFound,
                "The workspace host is not registered.",
            ));
        }
        let Some(record) = self
            .windows
            .get_mut(&window)
            .filter(|record| record.owned_by(record.dock_host.hwnd()))
        else {
            return Err(io::Error::new(
                ErrorKind::NotFound,
                "The reserved docked window is gone.",
            ));
        };
        if record.dock_host == new_host {
            return Ok(());
        }
        require_local_host(new_host)?;
        if hung(window.hwnd()) {
            return Err(hung_error());
        }
        hide(window.hwnd())?;
        record.revealed = false;
        record.ensure_claim()?;
        set_long(window.hwnd(), GWLP_HWNDPARENT, new_host.0)?;
        if !record.owned_by(new_host.hwnd()) {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "Windows did not change the workspace owner.",
            ));
        }
        record.dock_host = new_host;
        record.fit = None;
        self.update_hover();
        Ok(())
    }

    pub fn workspace_host(&self, window: WindowHandle) -> Option<WindowHandle> {
        self.windows.get(&window).map(|record| record.dock_host)
    }

    fn has_host(&self, host: WindowHandle) -> bool {
        host == self.host || self.workspace_hosts.contains(&host)
    }

    pub fn attach(&mut self, candidate: &WindowCandidate) -> io::Result<()> {
        let window = candidate.handle.hwnd();
        if candidate.process_id == std::process::id() || !top_level(window) || !candidate.is_alive()
        {
            return Err(io::Error::new(
                ErrorKind::NotFound,
                "The original application window is no longer available.",
            ));
        }
        if self.windows.contains_key(&candidate.handle) || claim(window) != 0 {
            return Err(io::Error::new(
                ErrorKind::AlreadyExists,
                "The window is already docked.",
            ));
        }
        if hung(window) || full_screen(window) {
            return Err(io::Error::new(
                ErrorKind::Unsupported,
                "The window is busy or full-screen. Keep it linked on the desktop.",
            ));
        }
        crate::diagnostics::require_embedding_access(candidate.process_id)?;

        let record = Docked::snapshot(candidate.clone(), self.host)?;
        if self.guardian.is_some() {
            let records = self
                .windows
                .values()
                .chain([&record])
                .map(RecoveryWindow::capture)
                .collect::<io::Result<Vec<_>>>()?;
            if let Some(guardian) = &mut self.guardian {
                guardian.save(records)?;
            }
        }
        if !candidate.is_alive() || claim(window) != 0 {
            return Err(io::Error::new(
                ErrorKind::NotFound,
                "The window changed during attachment.",
            ));
        }
        // SAFETY: the target has just been checked against its process identity. The value is
        // an opaque scalar token, not a dereferenceable address, and CLAIM is a static string.
        ok(unsafe { SetPropW(window, CLAIM, record.token as _) })?;
        self.windows.insert(candidate.handle, record);

        let result = self.windows[&candidate.handle].embed(self.host.hwnd());
        if let Err(cause) = result {
            if let Err(restore) = self.release(candidate.handle) {
                return Err(io::Error::other(format!(
                    "Docking failed ({cause}). Window restoration needs a retry ({restore})."
                )));
            }
            return Err(cause);
        }
        Ok(())
    }

    pub fn release(&mut self, window: WindowHandle) -> io::Result<bool> {
        let Some(record) = self.windows.get(&window) else {
            return Ok(false);
        };
        record.restore_if_present()?;
        self.windows.remove(&window);
        self.update_hover();
        if let Some(guardian) = &mut self.guardian
            && self.windows.is_empty()
        {
            // Stale entries no longer match their live claims. Prune the journal after
            // the last window has been restored.
            let _ = guardian.save(Vec::new());
        }
        Ok(true)
    }

    pub fn release_all(&mut self) -> io::Result<()> {
        let handles: Vec<_> = self.windows.keys().copied().collect();
        let mut first_error = None;
        for handle in handles {
            if let Err(error) = self.release(handle) {
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    pub fn is_alive(&self, window: WindowHandle) -> bool {
        self.windows
            .get(&window)
            .is_some_and(|record| record.owned_by(record.dock_host.hwnd()))
    }

    /// The original identity of the window still owned by this dock host.
    pub fn docked_candidate(&self, window: WindowHandle) -> Option<&WindowCandidate> {
        self.windows
            .get(&window)
            .filter(|record| record.owned_by(record.dock_host.hwnd()))
            .map(|record| &record.candidate)
    }

    pub fn title(&self, window: WindowHandle) -> Option<String> {
        self.is_alive(window).then(|| window_title(window.hwnd()))
    }

    pub fn supports_opacity(&self, window: WindowHandle) -> bool {
        self.windows.get(&window).is_some_and(|record| {
            record.owned_by(record.dock_host.hwnd()) && record.extended as u32 & WS_EX_LAYERED == 0
        })
    }

    /// Apply a dock-owned alpha layer while preserving applications that use their own layer.
    pub fn set_opacity(&mut self, window: WindowHandle, percent: u8) -> io::Result<bool> {
        if !self.supports_opacity(window) {
            return Ok(false);
        }
        let record = self
            .windows
            .get_mut(&window)
            .expect("opacity requires a tracked window");
        let window = window.hwnd();
        if hung(window) {
            return Err(hung_error());
        }
        let percent = percent.clamp(15, 100);
        let extended = long(window, GWL_EXSTYLE) as u32;
        if percent == record.managed_opacity.unwrap_or(100)
            && (extended & WS_EX_LAYERED != 0) == record.managed_opacity.is_some()
        {
            return Ok(true);
        }
        if record.managed_opacity.is_none() && extended & WS_EX_LAYERED != 0 {
            return Ok(false);
        }
        record.ensure_claim()?;
        if percent == 100 {
            set_long(window, GWL_EXSTYLE, (extended & !WS_EX_LAYERED) as isize)?;
            record.managed_opacity = None;
            frame_redraw(window);
            return Ok(true);
        }
        if extended & WS_EX_LAYERED == 0 {
            set_long(window, GWL_EXSTYLE, (extended | WS_EX_LAYERED) as isize)?;
        }
        let alpha = ((u16::from(percent) * 255 + 50) / 100) as u8;
        // SAFETY: the exact pane is verified and has the layered style. Only scalar UI
        // attributes are passed, using alpha without a transparent color key.
        if let Err(error) = ok(unsafe { SetLayeredWindowAttributes(window, 0, alpha, LWA_ALPHA) }) {
            if extended & WS_EX_LAYERED == 0 && record.ensure_claim().is_ok() {
                let _ = set_long(window, GWL_EXSTYLE, extended as isize);
            }
            return Err(error);
        }
        record.managed_opacity = Some(percent);
        Ok(true)
    }

    pub fn set_hover_enabled(&mut self, enabled: bool) -> io::Result<()> {
        if enabled && self.hover.is_none() {
            self.hover = Some(HoverWheel::start(self.host)?);
            self.update_hover();
        } else if !enabled {
            self.hover = None;
        }
        Ok(())
    }

    /// Forward wheel messages delivered to the shell as a fallback to the low-level hook.
    pub fn forward_wheel(&self, message: u32, wparam: usize, lparam: isize) -> bool {
        self.hover
            .as_ref()
            .is_some_and(|hover| hover.forward(message, wparam, lparam))
    }

    fn update_hover(&self) {
        if let Some(hover) = &self.hover {
            hover.update(self.windows.values().filter_map(|record| {
                let fit = record.fit.filter(|_| record.revealed)?;
                Some(HoverTarget {
                    window: record.candidate.handle,
                    host: record.dock_host,
                    claim: record.token,
                    bounds: Rect {
                        x: fit.actual.x + fit.clip.x,
                        y: fit.actual.y + fit.clip.y,
                        ..fit.clip
                    },
                    console: record.candidate.class_name == "ConsoleWindowClass",
                    terminal: record.candidate.class_name == "CASCADIA_HOSTING_WINDOW_CLASS",
                })
            }));
        }
    }

    pub fn activate(&self, window: WindowHandle) -> io::Result<bool> {
        if !self.is_alive(window) {
            return Ok(false);
        }
        let window = window.hwnd();
        // SAFETY: opaque HWND queries for the window identified in this record.
        if unsafe {
            IsWindowVisible(window) == 0
                || IsWindowEnabled(window) == 0
                || IsHungAppWindow(window) != 0
        } {
            return Ok(false);
        }
        // SAFETY: Win32 validates the opaque HWND, and enforces foreground activation rules.
        unsafe { SetForegroundWindow(window) };
        let (_, target_thread) = window_pid_tid(window);
        let mut state = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: `state` has the Win32 size and all HWNDs are opaque. Preserve an existing
        // child-control focus. Join input queues only after Windows allowed the activation.
        unsafe {
            if GetForegroundWindow() != window {
                return Ok(false);
            }
            if GetGUIThreadInfo(target_thread, &mut state) != 0
                && state.hwndFocus != window
                && (state.hwndFocus.is_null() || IsChild(window, state.hwndFocus) == 0)
            {
                let current = GetCurrentThreadId();
                let joined =
                    current != target_thread && AttachThreadInput(current, target_thread, 1) != 0;
                if current == target_thread || joined {
                    SetFocus(window);
                }
                if joined {
                    AttachThreadInput(current, target_thread, 0);
                }
            }
        }
        Ok(true)
    }

    /// Fit and reveal the selected windows in screen coordinates. Unplaced panes stay hidden.
    pub fn synchronize(&mut self, host_visible: bool, placements: &[Placement]) -> io::Result<()> {
        self.synchronize_host(self.host, host_visible, placements)
    }

    pub fn synchronize_host(
        &mut self,
        handle: WindowHandle,
        host_visible: bool,
        placements: &[Placement],
    ) -> io::Result<()> {
        if !self.has_host(handle) {
            return Err(io::Error::new(
                ErrorKind::NotFound,
                "The workspace host is not registered.",
            ));
        }
        let host = handle.hwnd();
        let now = Instant::now();
        let audit = self
            .last_audit
            .get(&handle)
            .is_none_or(|last| now.duration_since(*last) >= AUDIT_INTERVAL);
        if audit {
            self.last_audit.insert(handle, now);
        }

        let mut wanted = HashSet::new();
        let mut visible = Vec::new();
        let mut moves = Vec::new();
        let mut first_error = None;
        // SAFETY: these visibility checks query the host HWND from the current UI thread.
        if host_visible && unsafe { IsWindowVisible(host) != 0 && IsIconic(host) == 0 } {
            for &placement in placements {
                let Some(visible_area) = placement.visible_area() else {
                    continue;
                };
                let Some(record) = self.windows.get(&placement.window) else {
                    continue;
                };
                if record.dock_host != handle
                    || !record.owned_by(host)
                    || !wanted.insert(placement.window)
                {
                    continue;
                }
                let window = placement.window.hwnd();
                if hung(window) {
                    first_error.get_or_insert_with(hung_error);
                    continue;
                }
                let is_visible = is_visible(window);
                let needs_move = record.fit.is_none_or(|fit| {
                    fit.requested != placement.bounds
                        || (audit || !is_visible)
                            && window_rect(window).is_ok_and(|actual| actual != fit.actual)
                });
                if needs_move {
                    moves.push(placement);
                }
                if needs_move
                    || !is_visible
                    || !record.revealed
                    || audit
                    || record
                        .fit
                        .is_none_or(|fit| fit.visible_area != visible_area)
                {
                    visible.push((placement, visible_area, is_visible, needs_move));
                }
            }
        }

        for record in self.windows.values_mut() {
            if record.dock_host != handle
                || wanted.contains(&record.candidate.handle)
                || !record.owned_by(host)
                || (!audit && !record.revealed)
            {
                continue;
            }
            match hide(record.candidate.handle.hwnd()) {
                Ok(()) => record.revealed = false,
                Err(error) => {
                    first_error.get_or_insert(error);
                }
            }
        }

        let failed = position_windows(&moves, |placement| self.is_alive(placement.window));
        for (placement, visible_area, was_visible, moved) in visible {
            let record = &mut self
                .windows
                .get_mut(&placement.window)
                .expect("placement was just collected");
            let outcome = if failed.contains(&placement.window) {
                Err(io::Error::other(
                    "Windows did not position a docked application.",
                ))
            } else if record.owned_by(host) {
                record.fit(
                    placement.bounds,
                    visible_area,
                    host,
                    was_visible,
                    moved,
                    audit,
                )
            } else {
                continue;
            };
            if let Err(error) = outcome {
                record.fit = None;
                // Keep an unpositioned pane out of the way until a subsequent sync retries.
                if record.owned_by(host) && hide(placement.window.hwnd()).is_ok() {
                    record.revealed = false;
                }
                first_error.get_or_insert(error);
            }
        }
        self.update_hover();
        first_error.map_or(Ok(()), Err)
    }
}

impl Drop for DockHost {
    fn drop(&mut self) {
        self.hover = None;
        let _ = self.release_all();
    }
}

#[derive(Clone, Copy)]
struct Fit {
    requested: Rect,
    visible_area: Rect,
    actual: Rect,
    clip: Rect,
}

struct Docked {
    candidate: WindowCandidate,
    token: usize,
    initial_owner: WindowHandle,
    initial_owner_identity: (u32, u32),
    style: isize,
    extended: isize,
    rect: Rect,
    placement: WINDOWPLACEMENT,
    region: Option<Region>,
    visible: bool,
    dock_host: WindowHandle,
    managed_opacity: Option<u8>,
    fit: Option<Fit>,
    revealed: bool,
}

impl Docked {
    fn snapshot(candidate: WindowCandidate, dock_host: WindowHandle) -> io::Result<Self> {
        let window = candidate.handle.hwnd();
        let mut placement = WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        // SAFETY: Win32 writes into a correctly sized WINDOWPLACEMENT allocation.
        ok(unsafe { GetWindowPlacement(window, &mut placement) })?;
        let initial_owner = owner(window);
        // Different WindowDock instances must not repeat a prior journal's live claim.
        let token = RandomState::new().hash_one((
            std::process::id(),
            NEXT_CLAIM.fetch_add(1, Ordering::Relaxed),
        )) as usize;
        if token == 0 {
            return Err(io::Error::other("Window claim counter exhausted."));
        }
        Ok(Self {
            candidate,
            token,
            initial_owner: WindowHandle(initial_owner as isize),
            initial_owner_identity: window_pid_tid(initial_owner),
            style: long(window, GWL_STYLE),
            extended: long(window, GWL_EXSTYLE),
            rect: window_rect(window)?,
            placement,
            region: Region::capture(window)?,
            visible: is_visible(window),
            dock_host,
            managed_opacity: None,
            fit: None,
            revealed: false,
        })
    }

    fn ensure_claim(&self) -> io::Result<()> {
        if self.candidate.matches_claim(self.token) && top_level(self.candidate.handle.hwnd()) {
            Ok(())
        } else {
            Err(io::Error::new(
                ErrorKind::NotFound,
                "The original window handle is no longer available.",
            ))
        }
    }

    fn owned_by(&self, host: HWND) -> bool {
        self.candidate.matches_claim(self.token) && owner(self.candidate.handle.hwnd()) == host
    }

    fn embed(&self, host: HWND) -> io::Result<()> {
        self.ensure_claim()?;
        let window = self.candidate.handle.hwnd();
        // SAFETY: confirmed the exact foreign window and used a no-activate show command to
        // return minimized/maximized panes to normal geometry before applying the dock frame.
        unsafe {
            if IsIconic(window) != 0 || IsZoomed(window) != 0 {
                ShowWindow(window, SW_SHOWNOACTIVATE);
            }
        }
        self.ensure_claim()?;
        hide(window)?;
        self.ensure_claim()?;
        let style_mask = WS_CHILD
            | WS_CAPTION
            | WS_THICKFRAME
            | WS_SYSMENU
            | WS_MINIMIZEBOX
            | WS_MAXIMIZEBOX
            | WS_MINIMIZE
            | WS_MAXIMIZE
            | WS_VISIBLE;
        set_long(
            window,
            GWL_STYLE,
            ((self.style as u32) & !style_mask) as isize,
        )?;
        let extended =
            ((self.extended as u32) & !(WS_EX_APPWINDOW | WS_EX_TOPMOST)) | WS_EX_TOOLWINDOW;
        set_long(window, GWL_EXSTYLE, extended as isize)?;
        if self.extended as u32 & WS_EX_TOPMOST != 0 {
            // SAFETY: SWP_NOMOVE and SWP_NOSIZE retain the current dimensions. SetWindowPos
            // updates the topmost group in addition to the bits modified by SetWindowLongPtr.
            ok(unsafe { SetWindowPos(window, HWND_NOTOPMOST, 0, 0, 0, 0, VISIBILITY_FLAGS) })?;
        }
        self.ensure_claim()?;
        set_long(window, GWLP_HWNDPARENT, host as isize)?;
        if !self.owned_by(host) || !top_level(window) {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "Windows did not allow the requested top-level window ownership.",
            ));
        }
        // SAFETY: this HWND is still the docked top-level window. FRAMECHANGED makes Win32
        // recalculate its non-client area without changing the geometry or selecting it.
        ok(unsafe {
            SetWindowPos(
                window,
                null_mut(),
                0,
                0,
                0,
                0,
                VISIBILITY_FLAGS | SWP_NOZORDER | SWP_FRAMECHANGED,
            )
        })
    }

    fn restore(&self) -> io::Result<()> {
        self.ensure_claim()?;
        let window = self.candidate.handle.hwnd();
        if hung(window) {
            return Err(hung_error());
        }
        set_long(window, GWL_STYLE, self.style)?;
        set_long(window, GWL_EXSTYLE, self.extended)?;
        let original_owner = self.initial_owner.hwnd();
        let original_owner = if !original_owner.is_null()
            && window_pid_tid(original_owner) == self.initial_owner_identity
        {
            original_owner
        } else {
            null_mut()
        };
        self.ensure_claim()?;
        if owner(window) != original_owner {
            set_long(window, GWLP_HWNDPARENT, original_owner as isize)?;
        }
        let insert = if self.extended as u32 & WS_EX_TOPMOST != 0 {
            HWND_TOPMOST
        } else {
            HWND_NOTOPMOST
        };
        if self.rect.valid() {
            set_position(
                window,
                insert,
                self.rect,
                SWP_NOOWNERZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            )?;
        }
        self.ensure_claim()?;
        if let Some(region) = &self.region {
            Region::from_data(&region.data()?)?.assign(window)?;
        } else {
            Region::clear(window)?;
        }
        let mut placement = self.placement;
        if !self.visible {
            placement.showCmd = SW_HIDE as u32;
        } else if placement.showCmd == SW_SHOWNORMAL as u32 {
            placement.showCmd = SW_SHOWNOACTIVATE as u32;
        }
        self.ensure_claim()?;
        // SAFETY: pass the verified HWND and the original workspace placement structure, with
        // a no-activate command for an originally normal window.
        ok(unsafe { SetWindowPlacement(window, &placement) })?;
        frame_redraw(window);
        Ok(())
    }

    fn restore_if_present(&self) -> io::Result<bool> {
        if !self.candidate.matches_claim(self.token) {
            return Ok(false);
        }
        if !self.candidate.is_alive() || self.style as u32 & WS_CHILD != 0 {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "Could not verify the original window identity.",
            ));
        }
        self.restore()?;
        if self.candidate.matches_claim(self.token) {
            // SAFETY: this is the exact HWND and named property acquired on attach.
            // Its value is a scalar and owns no memory.
            let removed = unsafe { RemovePropW(self.candidate.handle.hwnd(), CLAIM) };
            if removed as usize != self.token && self.candidate.matches_claim(self.token) {
                return Err(io::Error::other(
                    "Windows did not clear the original window claim.",
                ));
            }
        }
        Ok(true)
    }

    fn fit(
        &mut self,
        requested: Rect,
        visible_area: Rect,
        host: HWND,
        was_visible: bool,
        moved: bool,
        audit: bool,
    ) -> io::Result<()> {
        let window = self.candidate.handle.hwnd();
        let actual = window_rect(window)?;
        let clip = visible_area
            .local_intersection(actual)
            .ok_or_else(|| io::Error::other("The application did not fit inside the workspace."))?;
        let clip_changed =
            self.fit.is_none_or(|fit| fit.clip != clip) || audit && !region_has_box(window, clip);
        if clip_changed {
            self.ensure_claim()?;
            Region::rectangle(clip)?.assign(window)?;
        }
        if !was_visible {
            self.ensure_claim()?;
            // SAFETY: Win32 resolves opaque z-order handles. Place the pane immediately above
            // the host when possible without activating the app or raising the host group.
            let above_host = unsafe { GetWindow(host, GW_HWNDPREV) };
            let insert = if !above_host.is_null()
                && long(above_host, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST == 0
            {
                above_host
            } else {
                HWND_TOP
            };
            let flags =
                VISIBILITY_FLAGS | SWP_SHOWWINDOW | if insert == window { SWP_NOZORDER } else { 0 };
            // SAFETY: identity was verified immediately before calculating this z-order change.
            ok(unsafe { SetWindowPos(window, insert, 0, 0, 0, 0, flags) })?;
        }
        self.fit = Some(Fit {
            requested,
            visible_area,
            actual,
            clip,
        });
        self.revealed = true;
        if moved || clip_changed || !was_visible {
            frame_redraw(window);
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct RecoveryWindow {
    candidate: WindowCandidate,
    token: usize,
    initial_owner: WindowHandle,
    initial_owner_identity: (u32, u32),
    style: isize,
    extended: isize,
    rect: Rect,
    flags: u32,
    show: u32,
    min: [i32; 2],
    max: [i32; 2],
    normal: [i32; 4],
    region: Option<Vec<u32>>,
    visible: bool,
}

impl RecoveryWindow {
    fn capture(record: &Docked) -> io::Result<Self> {
        let placement = record.placement;
        let normal = placement.rcNormalPosition;
        Ok(Self {
            candidate: record.candidate.clone(),
            token: record.token,
            initial_owner: record.initial_owner,
            initial_owner_identity: record.initial_owner_identity,
            style: record.style,
            extended: record.extended,
            rect: record.rect,
            flags: placement.flags,
            show: placement.showCmd,
            min: [placement.ptMinPosition.x, placement.ptMinPosition.y],
            max: [placement.ptMaxPosition.x, placement.ptMaxPosition.y],
            normal: [normal.left, normal.top, normal.right, normal.bottom],
            region: record.region.as_ref().map(Region::data).transpose()?,
            visible: record.visible,
        })
    }

    pub(crate) fn restore_if_present(&self) -> io::Result<bool> {
        if self.token == 0 || !self.candidate.matches_claim(self.token) {
            return Ok(false);
        }
        let record = Docked {
            candidate: self.candidate.clone(),
            token: self.token,
            initial_owner: self.initial_owner,
            initial_owner_identity: self.initial_owner_identity,
            style: self.style,
            extended: self.extended,
            rect: self.rect,
            placement: WINDOWPLACEMENT {
                length: size_of::<WINDOWPLACEMENT>() as u32,
                flags: self.flags,
                showCmd: self.show,
                ptMinPosition: POINT {
                    x: self.min[0],
                    y: self.min[1],
                },
                ptMaxPosition: POINT {
                    x: self.max[0],
                    y: self.max[1],
                },
                rcNormalPosition: RECT {
                    left: self.normal[0],
                    top: self.normal[1],
                    right: self.normal[2],
                    bottom: self.normal[3],
                },
            },
            region: self.region.as_deref().map(Region::from_data).transpose()?,
            visible: self.visible,
            dock_host: WindowHandle::default(),
            managed_opacity: None,
            fit: None,
            revealed: false,
        };
        record.restore_if_present()
    }
}

fn is_visible(window: HWND) -> bool {
    // SAFETY: visibility query for an opaque HWND.
    unsafe { IsWindowVisible(window) != 0 }
}

fn require_local_host(host: WindowHandle) -> io::Result<()> {
    // SAFETY: GetCurrentThreadId has no parameters or external memory effects.
    let current = unsafe { GetCurrentThreadId() };
    if !top_level(host.hwnd()) || window_pid_tid(host.hwnd()) != (std::process::id(), current) {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "The dock host must be a top-level window on this UI thread.",
        ));
    }
    Ok(())
}

fn hung(window: HWND) -> bool {
    // SAFETY: responsiveness query for an opaque HWND, without sending a window message.
    unsafe { IsHungAppWindow(window) != 0 }
}

fn hung_error() -> io::Error {
    io::Error::new(
        ErrorKind::WouldBlock,
        "A docked application is not responding. Try again when it responds.",
    )
}

fn hide(window: HWND) -> io::Result<()> {
    if !is_visible(window) {
        return Ok(());
    }
    if hung(window) {
        return Err(hung_error());
    }
    // SAFETY: the caller checked the claimed HWND; the flags change only visibility.
    ok(unsafe {
        SetWindowPos(
            window,
            null_mut(),
            0,
            0,
            0,
            0,
            VISIBILITY_FLAGS | SWP_HIDEWINDOW | SWP_NOZORDER,
        )
    })
}

fn set_position(window: HWND, insert: HWND, bounds: Rect, flags: u32) -> io::Result<()> {
    // SAFETY: handles are opaque and all dimensions and flags are supplied by value.
    ok(unsafe {
        SetWindowPos(
            window,
            insert,
            bounds.x,
            bounds.y,
            bounds.width,
            bounds.height,
            flags,
        )
    })
}

fn position_windows(
    moves: &[Placement],
    current: impl Fn(&Placement) -> bool,
) -> HashSet<WindowHandle> {
    let flags = POSITION_FLAGS | SWP_NOREDRAW | SWP_DEFERERASE;
    let mut stale = HashSet::new();
    if moves.len() > 1
        && let Ok(count) = moves.len().try_into()
    {
        // SAFETY: the returned opaque batch is passed forward by value. Win32 discards a
        // failed batch and consumes a successful batch at EndDeferWindowPos.
        let mut batch = unsafe { BeginDeferWindowPos(count) };
        for placement in moves {
            if batch.is_null() {
                break;
            }
            if !current(placement) {
                stale.insert(placement.window);
                continue;
            }
            let bounds = placement.bounds;
            // SAFETY: all placements refer to checked sibling top-level HWNDs. No pointers to
            // Rust data are received or retained by Win32.
            batch = unsafe {
                DeferWindowPos(
                    batch,
                    placement.window.hwnd(),
                    null_mut(),
                    bounds.x,
                    bounds.y,
                    bounds.width,
                    bounds.height,
                    flags,
                )
            };
        }
        // SAFETY: commit only a non-null batch supplied by Win32.
        if !batch.is_null() && unsafe { EndDeferWindowPos(batch) } != 0 {
            return stale;
        }
    }
    moves
        .iter()
        .filter(|placement| {
            !current(placement)
                || hung(placement.window.hwnd())
                || set_position(placement.window.hwnd(), null_mut(), placement.bounds, flags)
                    .is_err()
        })
        .map(|placement| placement.window)
        .collect()
}

fn region_has_box(window: HWND, expected: Rect) -> bool {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Gdi::GetWindowRgnBox;
    let mut bounds = RECT::default();
    // SAFETY: `bounds` provides writable storage for the returned RECT.
    let result = unsafe { GetWindowRgnBox(window, &mut bounds) };
    result != 0 && Rect::from(bounds) == expected
}
