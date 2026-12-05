use std::{
    ptr::null_mut,
    time::{Duration, Instant},
};

use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
    UI::WindowsAndMessaging::*,
};

use crate::{
    catalog::{WindowCandidate, claim},
    native::{Rect, cloaked, full_screen, top_level, window_rect},
    virtual_desktop::window_on_current_desktop,
};

const RESTORE_TIMEOUT: Duration = Duration::from_millis(365);
const SETTLE_TIME: Duration = Duration::from_millis(150);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExternalPlacement {
    Placed,
    Gone,
    Unresponsive,
    OtherDesktop,
    FullScreen,
    WindowsRefused,
    OutsideTile,
}

enum Phase {
    Restore { until: Instant },
    Measure { at: Instant, retry: bool },
    Done(ExternalPlacement),
}

/// One positioning request whose completion is observed separately from submission.
pub struct ExternalMove {
    window: WindowCandidate,
    target: Rect,
    phase: Phase,
}

/// Queue a linked window's move without waiting on the foreign window's message loop.
/// The caller checks that the window remains linked before each poll.
pub fn place_external(
    candidate: &WindowCandidate,
    bounds: Rect,
) -> Result<ExternalMove, ExternalPlacement> {
    if !bounds.valid() {
        return Err(ExternalPlacement::OutsideTile);
    }
    let window = eligible(candidate)?;
    let phase = if needs_restore(window) {
        // SAFETY: this is the verified, undocked HWND. The nonactivating command
        // posts the restore operation to the application's message queue.
        if unsafe { ShowWindowAsync(window, SW_SHOWNOACTIVATE) } == 0 {
            return Err(ExternalPlacement::WindowsRefused);
        }
        Phase::Restore {
            until: Instant::now() + RESTORE_TIMEOUT,
        }
    } else {
        queue_move(candidate, bounds, true)?
    };
    Ok(ExternalMove {
        window: candidate.clone(),
        target: bounds,
        phase,
    })
}

impl ExternalMove {
    pub fn matches(&self, candidate: &WindowCandidate) -> bool {
        self.window.handle == candidate.handle
            && self.window.process_id == candidate.process_id
            && self.window.thread_id == candidate.thread_id
            && self.window.process_start_ticks == candidate.process_start_ticks
            && self.window.class_name == candidate.class_name
    }

    /// Once the real visible frame matches the tile, return Placed. A second move
    /// allows the target window to apply non-client metrics for the new display.
    pub fn poll(&mut self) -> Option<ExternalPlacement> {
        if let Phase::Done(outcome) = self.phase {
            return Some(outcome);
        }
        match self.advance() {
            Ok(Some(phase)) => self.phase = phase,
            Ok(None) => {}
            Err(outcome) => self.phase = Phase::Done(outcome),
        }
        if let Phase::Done(outcome) = self.phase {
            Some(outcome)
        } else {
            None
        }
    }

    fn advance(&self) -> Result<Option<Phase>, ExternalPlacement> {
        let now = Instant::now();
        let hwnd = self.window.handle.hwnd();
        match self.phase {
            Phase::Restore { until } => {
                if needs_restore(hwnd) && now < until {
                    if !self.window.is_alive() {
                        return Err(ExternalPlacement::Gone);
                    }
                    return Ok(None);
                }
                eligible(&self.window)?;
                if needs_restore(hwnd) {
                    return Err(ExternalPlacement::WindowsRefused);
                }
                queue_move(&self.window, self.target, true).map(Some)
            }
            Phase::Measure { at, retry } if now >= at => {
                eligible(&self.window)?;
                if !needs_restore(hwnd) && near(visible_frame(hwnd)?, self.target) {
                    return Ok(Some(Phase::Done(ExternalPlacement::Placed)));
                }
                if !retry {
                    return Err(ExternalPlacement::OutsideTile);
                }
                queue_move(&self.window, self.target, false).map(Some)
            }
            _ => Ok(None),
        }
    }
}

fn eligible(candidate: &WindowCandidate) -> Result<HWND, ExternalPlacement> {
    let window = candidate.handle.hwnd();
    if !still_external(candidate) {
        return Err(ExternalPlacement::Gone);
    }
    if cloaked(window) || window_on_current_desktop(candidate.handle) == Some(false) {
        return Err(ExternalPlacement::OtherDesktop);
    }
    // SAFETY: The call queries the verified opaque HWND without invoking its window procedure.
    if unsafe { IsHungAppWindow(window) } != 0 {
        return Err(ExternalPlacement::Unresponsive);
    }
    if full_screen(window) {
        return Err(ExternalPlacement::FullScreen);
    }
    Ok(window)
}

fn still_external(candidate: &WindowCandidate) -> bool {
    let window = candidate.handle.hwnd();
    claim(window) == 0 && top_level(window) && candidate.is_alive()
}

fn needs_restore(window: HWND) -> bool {
    // SAFETY: Both functions query show state using an opaque HWND.
    unsafe { IsIconic(window) != 0 || IsZoomed(window) != 0 }
}

fn queue_move(
    candidate: &WindowCandidate,
    target: Rect,
    retry: bool,
) -> Result<Phase, ExternalPlacement> {
    let window = candidate.handle.hwnd();
    let original = window_rect(window).map_err(|_| ExternalPlacement::Gone)?;
    let frame = dwm_frame(window).unwrap_or(original);
    let adjusted = Rect {
        x: target.x.saturating_add(original.x.saturating_sub(frame.x)),
        y: target.y.saturating_add(original.y.saturating_sub(frame.y)),
        width: target
            .width
            .saturating_add(original.width.saturating_sub(frame.width)),
        height: target
            .height
            .saturating_add(original.height.saturating_sub(frame.height)),
    };
    if !adjusted.valid() {
        return Err(ExternalPlacement::OutsideTile);
    }
    if !still_external(candidate) {
        return Err(ExternalPlacement::Gone);
    }
    // SAFETY: Mutations target the reverified undocked HWND. No frame or owner fields
    // are touched, and the request to another input queue is asynchronous.
    let queued = unsafe {
        SetWindowPos(
            window,
            null_mut(),
            adjusted.x,
            adjusted.y,
            adjusted.width,
            adjusted.height,
            SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_ASYNCWINDOWPOS,
        )
    };
    if queued == 0 {
        return Err(ExternalPlacement::WindowsRefused);
    }
    Ok(Phase::Measure {
        at: Instant::now() + SETTLE_TIME,
        retry,
    })
}

fn visible_frame(window: HWND) -> Result<Rect, ExternalPlacement> {
    match dwm_frame(window) {
        Some(frame) => Ok(frame),
        None => window_rect(window).map_err(|_| ExternalPlacement::Gone),
    }
}

fn dwm_frame(window: HWND) -> Option<Rect> {
    let mut bounds = RECT::default();
    // SAFETY: DWM writes the frame attribute into an initialized RECT of exactly the supplied size.
    let result = unsafe {
        DwmGetWindowAttribute(
            window,
            DWMWA_EXTENDED_FRAME_BOUNDS as u32,
            (&raw mut bounds).cast(),
            size_of::<RECT>() as u32,
        )
    };
    let rect = Rect::from(bounds);
    (result >= 0 && rect.valid()).then_some(rect)
}

fn near(rect: Rect, target: Rect) -> bool {
    rect.x.abs_diff(target.x) <= 5
        && rect.y.abs_diff(target.y) <= 5
        && (rect.x.saturating_add(rect.width)).abs_diff(target.x + target.width) <= 5
        && (rect.y.saturating_add(rect.height)).abs_diff(target.y + target.height) <= 5
}
