use std::io;
use std::ptr::{null, null_mut};

use serde::{Deserialize, Serialize};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_INSUFFICIENT_BUFFER, FILETIME, GetLastError, HANDLE, HWND, RECT,
    SetLastError, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi::{
    CreateRectRgn, DeleteObject, ExtCreateRegion, GetMonitorInfoW, GetRegionData, GetWindowRgn,
    HRGN, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromWindow, RDH_RECTANGLES, RGNDATAHEADER,
    SetWindowRgn,
};
use windows_sys::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    QueryFullProcessImageNameW, WaitForSingleObject,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Deserialize, Serialize)]
pub struct WindowHandle(pub isize);

impl WindowHandle {
    pub(crate) fn hwnd(self) -> HWND {
        self.0 as HWND
    }
}

/// Device pixels in screen coordinates. Window regions use the same units relative to their origin.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub(crate) fn valid(self) -> bool {
        self.width > 0
            && self.height > 0
            && self.x.checked_add(self.width).is_some()
            && self.y.checked_add(self.height).is_some()
    }

    pub(crate) fn local_intersection(self, window: Self) -> Option<Self> {
        if !self.valid() || !window.valid() {
            return None;
        }
        let left = self.x.max(window.x);
        let top = self.y.max(window.y);
        let right = (self.x + self.width).min(window.x + window.width);
        let bottom = (self.y + self.height).min(window.y + window.height);
        if left >= right || top >= bottom {
            return None;
        }
        Some(Self {
            x: left - window.x,
            y: top - window.y,
            width: right - left,
            height: bottom - top,
        })
    }
}

impl From<RECT> for Rect {
    fn from(rect: RECT) -> Self {
        Self {
            x: rect.left,
            y: rect.top,
            width: rect.right.saturating_sub(rect.left),
            height: rect.bottom.saturating_sub(rect.top),
        }
    }
}

pub(crate) fn window_rect(window: HWND) -> io::Result<Rect> {
    let mut rect = RECT::default();
    // SAFETY: the handle is opaque and `rect` is a valid, writable RECT.
    ok(unsafe { GetWindowRect(window, &mut rect) })?;
    Ok(rect.into())
}

pub(crate) fn window_pid_tid(window: HWND) -> (u32, u32) {
    let mut process = 0;
    // SAFETY: the handle is opaque and `process` is a valid output pointer.
    let thread = unsafe { GetWindowThreadProcessId(window, &mut process) };
    (process, thread)
}

pub(crate) fn window_class(window: HWND) -> String {
    let mut buffer = [0; 256];
    // SAFETY: Win32 writes at most `buffer.len()` wide characters.
    let length = unsafe { GetClassNameW(window, buffer.as_mut_ptr(), buffer.len() as i32) };
    String::from_utf16_lossy(&buffer[..length.max(0) as usize])
}

pub(crate) fn window_title(window: HWND) -> String {
    let mut buffer = [0; 512];
    // SAFETY: Win32 writes at most `buffer.len()` wide characters. Foreign HWNDs
    // return cached title-bar text through this API without messaging their UI thread.
    let length = unsafe { GetWindowTextW(window, buffer.as_mut_ptr(), buffer.len() as i32) };
    if length < buffer.len() as i32 - 1 {
        return String::from_utf16_lossy(&buffer[..length.max(0) as usize]);
    }
    // SAFETY: reads the cached title length for an opaque handle.
    let capacity = unsafe { GetWindowTextLengthW(window) }
        .saturating_add(1)
        .clamp(512, 32_768);
    let mut larger = vec![0; capacity as usize];
    // SAFETY: the output buffer holds `capacity` wide characters.
    let length = unsafe { GetWindowTextW(window, larger.as_mut_ptr(), capacity) };
    String::from_utf16_lossy(&larger[..length.max(0) as usize])
}

pub(crate) fn top_level(window: HWND) -> bool {
    // SAFETY: opaque HWND queries. A null handle must not match itself.
    !window.is_null() && unsafe { GetAncestor(window, GA_ROOT) == window }
}

pub(crate) fn owner(window: HWND) -> HWND {
    // SAFETY: opaque HWND query with the owner selector.
    unsafe { GetWindow(window, GW_OWNER) }
}

pub(crate) fn cloaked(window: HWND) -> bool {
    let mut value = 0_u32;
    // SAFETY: DWMWA_CLOAKED writes one DWORD and the supplied size matches the allocation.
    unsafe {
        DwmGetWindowAttribute(
            window,
            DWMWA_CLOAKED as u32,
            (&mut value as *mut u32).cast(),
            4,
        ) >= 0
            && value != 0
    }
}

pub(crate) fn full_screen(window: HWND) -> bool {
    // SAFETY: these functions query opaque HWNDs. Monitor information is written into a
    // correctly sized `MONITORINFO` owned by this stack frame.
    unsafe {
        if IsIconic(window) != 0
            || IsZoomed(window) != 0
            || long(window, GWL_STYLE) as u32 & WS_CAPTION != 0
        {
            return false;
        }
        let monitor = MonitorFromWindow(window, MONITOR_DEFAULTTONULL);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        !monitor.is_null()
            && GetMonitorInfoW(monitor, &mut info) != 0
            && window_rect(window).is_ok_and(|rect| rect == Rect::from(info.rcMonitor))
    }
}

pub(crate) fn long(window: HWND, index: WINDOW_LONG_PTR_INDEX) -> isize {
    // SAFETY: queries the specified attribute of an opaque HWND.
    #[cfg(target_pointer_width = "64")]
    unsafe {
        GetWindowLongPtrW(window, index)
    }
    // SAFETY: the pointer-size API is a Win32 alias to the 32-bit API on this target.
    #[cfg(target_pointer_width = "32")]
    unsafe {
        GetWindowLongW(window, index) as isize
    }
}

pub(crate) fn set_long(window: HWND, index: WINDOW_LONG_PTR_INDEX, value: isize) -> io::Result<()> {
    // SAFETY: callers verify the window's identity and use only style and owner indices.
    // No Rust allocation or callback is passed. Clear last error to distinguish valid zero.
    unsafe {
        SetLastError(0);
        #[cfg(target_pointer_width = "64")]
        let previous = SetWindowLongPtrW(window, index, value);
        #[cfg(target_pointer_width = "32")]
        let previous = SetWindowLongW(window, index, value as i32) as isize;
        if previous == 0 && GetLastError() != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

pub(crate) fn ok(result: i32) -> io::Result<()> {
    if result != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

pub(crate) struct ProcessHandle(HANDLE);

impl ProcessHandle {
    pub(crate) fn open(process_id: u32) -> io::Result<Self> {
        Self::open_with(process_id, PROCESS_QUERY_LIMITED_INFORMATION)
    }

    pub(crate) fn open_for_wait(process_id: u32) -> io::Result<Self> {
        Self::open_with(
            process_id,
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
        )
    }

    fn open_with(process_id: u32, access: u32) -> io::Result<Self> {
        // SAFETY: requests a query or synchronization handle, with no inheritance.
        let handle = unsafe { OpenProcess(access, 0, process_id) };
        if handle.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(handle))
        }
    }

    pub(crate) fn wait(&self, timeout_ms: u32) -> io::Result<bool> {
        // SAFETY: this method is used with the handle opened with PROCESS_SYNCHRONIZE.
        match unsafe { WaitForSingleObject(self.0, timeout_ms) } {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            _ => Err(io::Error::last_os_error()),
        }
    }

    pub(crate) fn start_ticks(&self) -> io::Result<u64> {
        const FILETIME_TO_DOTNET_EPOCH: u64 = 504_911_232_000_000_000;
        let mut created = FILETIME::default();
        let mut exited = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        // SAFETY: the handle is open for queries and every output is an independent FILETIME.
        ok(unsafe { GetProcessTimes(self.0, &mut created, &mut exited, &mut kernel, &mut user) })?;
        Ok(
            ((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
                + FILETIME_TO_DOTNET_EPOCH,
        )
    }

    pub(crate) fn executable_path(&self) -> io::Result<String> {
        fn query(handle: HANDLE, buffer: &mut [u16]) -> io::Result<String> {
            let mut length = buffer.len() as u32;
            // SAFETY: the handle is open for queries and the buffer has `length` UTF-16 code units.
            ok(unsafe { QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut length) })?;
            Ok(String::from_utf16_lossy(&buffer[..length as usize]))
        }
        match query(self.0, &mut [0; 512]) {
            Err(error) if error.raw_os_error() == Some(ERROR_INSUFFICIENT_BUFFER as i32) => {
                query(self.0, &mut vec![0; 32_768])
            }
            result => result,
        }
    }
}

impl Drop for ProcessHandle {
    fn drop(&mut self) {
        // SAFETY: this is the unique owner of the handle returned by OpenProcess.
        unsafe { CloseHandle(self.0) };
    }
}

pub(crate) struct Region(HRGN);

const MAX_REGION_BYTES: usize = 4 * 1024 * 1024;

impl Region {
    pub(crate) fn rectangle(rect: Rect) -> io::Result<Self> {
        // SAFETY: takes coordinates by value and returns a region owned by the caller.
        let region = unsafe {
            CreateRectRgn(
                rect.x,
                rect.y,
                rect.x.saturating_add(rect.width),
                rect.y.saturating_add(rect.height),
            )
        };
        if region.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(region))
        }
    }

    pub(crate) fn capture(window: HWND) -> io::Result<Option<Self>> {
        let region = Self::rectangle(Rect::default())?;
        // SAFETY: Win32 writes into the supplied region without taking ownership.
        Ok((unsafe { GetWindowRgn(window, region.0) } != 0).then_some(region))
    }

    pub(crate) fn data(&self) -> io::Result<Vec<u32>> {
        // SAFETY: a null output pointer asks GDI for the required byte length only.
        let size = unsafe { GetRegionData(self.0, 0, null_mut()) } as usize;
        if size < size_of::<RGNDATAHEADER>() || size > MAX_REGION_BYTES || !size.is_multiple_of(4) {
            return Err(io::Error::other("Window region size is invalid."));
        }
        let mut words = vec![0_u32; size / 4];
        // SAFETY: the aligned region data allocation holds exactly `size` writable bytes.
        let written = unsafe { GetRegionData(self.0, size as u32, words.as_mut_ptr().cast()) };
        if written as usize != size {
            return Err(io::Error::last_os_error());
        }
        Ok(words)
    }

    pub(crate) fn from_data(words: &[u32]) -> io::Result<Self> {
        let size = size_of_val(words);
        let header = size_of::<RGNDATAHEADER>();
        let valid = size >= header
            && size <= MAX_REGION_BYTES
            && words[0] as usize == header
            && words[1] == RDH_RECTANGLES
            && (words[2] as usize)
                .checked_mul(size_of::<RECT>())
                .and_then(|bytes| bytes.checked_add(header))
                == Some(size);
        if !valid {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid saved window region.",
            ));
        }
        // SAFETY: the buffer is aligned and its length includes the header and declared rectangles.
        let region = unsafe { ExtCreateRegion(null(), size as u32, words.as_ptr().cast()) };
        if region.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(region))
        }
    }

    pub(crate) fn assign(mut self, window: HWND) -> io::Result<()> {
        // SAFETY: `self` owns a valid GDI region. Win32 takes ownership only on success.
        ok(unsafe { SetWindowRgn(window, self.0, 0) })?;
        self.0 = null_mut();
        Ok(())
    }

    pub(crate) fn clear(window: HWND) -> io::Result<()> {
        if Self::capture(window)?.is_some() {
            // SAFETY: a null region removes the current window region per the Win32 contract.
            ok(unsafe { SetWindowRgn(window, null_mut(), 0) })?;
        }
        Ok(())
    }
}

impl Drop for Region {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: only regions whose ownership was never transferred reach this branch.
            unsafe { DeleteObject(self.0) };
        }
    }
}

pub(crate) fn frame_redraw(window: HWND) {
    use windows_sys::Win32::Graphics::Gdi::{
        RDW_ALLCHILDREN, RDW_FRAME, RDW_INVALIDATE, RedrawWindow,
    };
    // SAFETY: null rectangle and region invalidate the whole window. No immediate paint is requested.
    unsafe {
        RedrawWindow(
            window,
            null(),
            null_mut(),
            RDW_INVALIDATE | RDW_FRAME | RDW_ALLCHILDREN,
        )
    };
}
