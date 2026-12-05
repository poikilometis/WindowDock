use std::collections::HashMap;
use std::io;
use std::marker::PhantomData;
use std::ptr::{null, null_mut};
use std::rc::Rc;

use windows_sys::Win32::Devices::Display::*;
use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, LPARAM, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
};
use windows_sys::Win32::System::Power::{
    ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
};
use windows_sys::Win32::UI::{
    HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
    WindowsAndMessaging::*,
};

use crate::catalog::{WindowCandidate, claim};
use crate::native::{Rect, ok};
use crate::virtual_desktop::window_on_current_desktop;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Monitor {
    pub device: String,
    pub name: String,
    pub bounds: Rect,
    pub work_area: Rect,
    pub primary: bool,
    pub dpi: u32,
}

impl Monitor {
    /// Stable name when unique, with the established bounds-qualified key for duplicates.
    pub fn layout_key(&self, displays: &[Self]) -> String {
        if !self.name.trim().is_empty()
            && displays
                .iter()
                .filter(|display| display.name == self.name)
                .count()
                == 1
        {
            return self.name.clone();
        }
        self.placement_key()
    }

    pub fn placement_key(&self) -> String {
        let name = &self.name;
        format!(
            "{name}|{},{}:{}x{}",
            self.bounds.x, self.bounds.y, self.bounds.width, self.bounds.height
        )
    }

    pub fn matches_layout_key(&self, key: &str, displays: &[Self]) -> bool {
        self.device == key || self.layout_key(displays) == key || self.placement_key() == key
    }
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
            let (mut dpi, mut vertical) = (96, 96);
            // SAFETY: The monitor comes from EnumDisplayMonitors and both DPI outputs are writable.
            if unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut vertical) } < 0
                || !(72..=960).contains(&dpi)
            {
                dpi = 96;
            }
            monitors.push(Monitor {
                device: String::from_utf16_lossy(&info.szDevice[..end]),
                name: String::new(),
                bounds: info.monitorInfo.rcMonitor.into(),
                work_area: info.monitorInfo.rcWork.into(),
                primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
                dpi,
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
    if let Some(names) = monitor_names() {
        for monitor in &mut monitors {
            monitor
                .name
                .clone_from(names.get(&monitor.device).unwrap_or(&monitor.device));
        }
    }
    monitors.sort_by(|left, right| {
        right
            .primary
            .cmp(&left.primary)
            .then_with(|| left.device.cmp(&right.device))
    });
    Ok(monitors)
}

fn monitor_names() -> Option<HashMap<String, String>> {
    for _ in 0..3 {
        let mut path_count = 0;
        let mut mode_count = 0;
        // SAFETY: two initialized counters receive the active configuration buffer sizes.
        let result = unsafe {
            GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut path_count, &mut mode_count)
        };
        if result != ERROR_SUCCESS || path_count > 256 || mode_count > 1_024 {
            break;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
        // SAFETY: each output buffer has exactly the size reported by the preceding
        // call. An insufficient-size result is retried in case of a topology change.
        let result = unsafe {
            QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut path_count,
                paths.as_mut_ptr(),
                &mut mode_count,
                modes.as_mut_ptr(),
                null_mut(),
            )
        };
        if result == ERROR_INSUFFICIENT_BUFFER {
            continue;
        }
        if result != ERROR_SUCCESS {
            break;
        }
        let mut names = HashMap::new();
        for path in paths.into_iter().take(path_count as usize) {
            let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                    size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                    adapterId: path.sourceInfo.adapterId,
                    id: path.sourceInfo.id,
                },
                ..DISPLAYCONFIG_SOURCE_DEVICE_NAME::default()
            };
            let mut target = DISPLAYCONFIG_TARGET_DEVICE_NAME {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                    size: size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
                    adapterId: path.targetInfo.adapterId,
                    id: path.targetInfo.id,
                },
                ..DISPLAYCONFIG_TARGET_DEVICE_NAME::default()
            };
            // SAFETY: The first fields are the headers of these live C-layout
            // structures, with the exact sizes and request kinds that Windows expects.
            if unsafe {
                DisplayConfigGetDeviceInfo((&raw mut source).cast()) == 0
                    && DisplayConfigGetDeviceInfo((&raw mut target).cast()) == 0
            } {
                let device = utf16_text(&source.viewGdiDeviceName);
                let name = utf16_text(&target.monitorFriendlyDeviceName);
                names.entry(device).or_insert(name);
            }
        }
        return Some(names);
    }
    None
}

fn utf16_text(buffer: &[u16]) -> String {
    let end = buffer
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..end])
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
