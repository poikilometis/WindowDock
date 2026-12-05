use std::io::{self, ErrorKind};
use std::marker::PhantomData;
use std::ptr::{null, null_mut};
use std::rc::Rc;

use windows_sys::Win32::Foundation::{LPARAM, RECT};
use windows_sys::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
};
use windows_sys::Win32::System::Power::{
    ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::catalog::{WindowCandidate, claim};
use crate::native::{Rect, cloaked, full_screen, ok, window_rect};
use crate::virtual_desktop::window_on_current_desktop;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Monitor {
    pub device: String,
    pub bounds: Rect,
    pub work_area: Rect,
    pub primary: bool,
}

/// Monitor names and usable areas in the caller's virtual screen coordinates.
pub fn monitors() -> io::Result<Vec<Monitor>> {
    unsafe extern "system" fn remember(
        monitor: HMONITOR,
        _: HDC,
        _: *mut RECT,
        data: LPARAM,
    ) -> i32 {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        // SAFETY: MONITORINFO is the leading field of the C-layout MONITORINFOEXW. The
        // structure size tells Win32 it can also fill in the device name.
        if unsafe { GetMonitorInfoW(monitor, (&raw mut info).cast()) } != 0 {
            let end = info
                .szDevice
                .iter()
                .position(|&unit| unit == 0)
                .unwrap_or(info.szDevice.len());
            // SAFETY: EnumDisplayMonitors runs synchronously. Its callback owns this temporary
            // reference into the vector passed by the caller.
            let monitors = unsafe { &mut *(data as *mut Vec<Monitor>) };
            monitors.push(Monitor {
                device: String::from_utf16_lossy(&info.szDevice[..end]),
                bounds: info.monitorInfo.rcMonitor.into(),
                work_area: info.monitorInfo.rcWork.into(),
                primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
            });
        }
        1
    }

    let mut monitors = Vec::<Monitor>::new();
    // SAFETY: the vector is kept alive throughout enumeration and the pointer is not retained.
    ok(unsafe {
        EnumDisplayMonitors(
            null_mut(),
            null(),
            Some(remember),
            (&mut monitors as *mut Vec<Monitor>) as LPARAM,
        )
    })?;
    monitors.sort_by(|left, right| {
        right
            .primary
            .cmp(&left.primary)
            .then_with(|| left.device.cmp(&right.device))
    });
    Ok(monitors)
}

/// Prevent automatic system sleep while allowing the display to follow its idle timer.
/// Set and drop this guard on the same thread.
#[derive(Default)]
pub struct Wakefulness {
    awake: bool,
    _thread: PhantomData<Rc<()>>,
}

impl Wakefulness {
    pub fn set(&mut self, awake: bool) -> io::Result<()> {
        if self.awake == awake {
            return Ok(());
        }
        let flags = ES_CONTINUOUS | if awake { ES_SYSTEM_REQUIRED } else { 0 };
        // SAFETY: the thread-scoped power request uses only supported scalar flags.
        if unsafe { SetThreadExecutionState(flags) } == 0 {
            return Err(io::Error::other(
                "Windows did not change the sleep prevention setting.",
            ));
        }
        self.awake = awake;
        Ok(())
    }
}

impl Drop for Wakefulness {
    fn drop(&mut self) {
        let _ = self.set(false);
    }
}

/// Ask Windows to restore and activate a linked, undocked app window.
pub fn activate_external(candidate: &WindowCandidate) -> io::Result<bool> {
    let window = candidate.handle.hwnd();
    if claim(window) != 0 || !candidate.is_alive() {
        return Ok(false);
    }
    if window_on_current_desktop(candidate.handle) == Some(false) {
        return Ok(false);
    }
    // SAFETY: activate only the linked window after validating its recorded process identity.
    unsafe {
        if IsHungAppWindow(window) != 0 {
            return Ok(false);
        }
        if IsIconic(window) != 0 {
            ShowWindowAsync(window, SW_RESTORE);
        }
        SetForegroundWindow(window);
        Ok(GetForegroundWindow() == window)
    }
}

/// Request placement of an undocked window while preserving its style and window owner.
/// Windows may apply the move asynchronously to a window on another UI thread.
pub fn place_external(candidate: &WindowCandidate, bounds: Rect) -> io::Result<()> {
    if !bounds.valid() {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "The target desktop area is empty.",
        ));
    }
    let window = candidate.handle.hwnd();
    if claim(window) != 0 || !candidate.is_alive() {
        return Err(io::Error::new(
            ErrorKind::NotFound,
            "The linked window is no longer available.",
        ));
    }
    if cloaked(window)
        || window_on_current_desktop(candidate.handle) == Some(false)
        || full_screen(window)
    {
        return Err(io::Error::new(
            ErrorKind::Unsupported,
            "The linked window is full-screen or on another virtual desktop.",
        ));
    }
    // SAFETY: query this linked opaque HWND without synchronously messaging its process.
    if unsafe { IsHungAppWindow(window) } != 0 {
        return Err(io::Error::new(
            ErrorKind::WouldBlock,
            "The linked window is not responding.",
        ));
    }
    let original = window_rect(window)?;
    let mut frame = RECT::default();
    // SAFETY: DWM writes the frame attribute into an initialized RECT of exactly the supplied size.
    let result = unsafe {
        DwmGetWindowAttribute(
            window,
            DWMWA_EXTENDED_FRAME_BOUNDS as u32,
            (&mut frame as *mut RECT).cast(),
            size_of::<RECT>() as u32,
        )
    };
    let frame = Rect::from(frame);
    let adjusted = if result >= 0 && frame.valid() {
        Rect {
            x: bounds.x.saturating_add(original.x.saturating_sub(frame.x)),
            y: bounds.y.saturating_add(original.y.saturating_sub(frame.y)),
            width: bounds
                .width
                .saturating_add(original.width.saturating_sub(frame.width)),
            height: bounds
                .height
                .saturating_add(original.height.saturating_sub(frame.height)),
        }
    } else {
        bounds
    };
    if !adjusted.valid() || !candidate.is_alive() || claim(window) != 0 {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "The linked window bounds changed before placement.",
        ));
    }
    // SAFETY: all mutations target only the reverified linked HWND. No frame or owner fields
    // are touched, and the asynchronous request cannot block this thread on its window procedure.
    unsafe {
        if IsIconic(window) != 0 || IsZoomed(window) != 0 {
            ShowWindowAsync(window, SW_SHOWNOACTIVATE);
        }
        ok(SetWindowPos(
            window,
            null_mut(),
            adjusted.x,
            adjusted.y,
            adjusted.width,
            adjusted.height,
            SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_ASYNCWINDOWPOS,
        ))
    }
}
