use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::null_mut;

use serde::Serialize;
use windows_sys::Win32::Foundation::{HANDLE, HWND, LPARAM};
use windows_sys::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_ELEVATION,
    TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenElevation, TokenIntegrityLevel,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::Input::{Ime::ImmIsIME, KeyboardAndMouse::GetKeyboardLayout};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::native::{
    ProcessHandle, Rect, cloaked, full_screen, long, top_level, window_class, window_pid_tid,
    window_rect,
};
use crate::system::monitors;

const MAX_WINDOWS: usize = 256;
const USAGE: &str = "Usage: windowdock --window-diagnostics OUTPUT [--hwnd DECIMAL_OR_0xHEX]";

#[derive(Serialize)]
struct Report {
    schema_version: u32,
    windowdock_version: &'static str,
    reporter_security: SecurityContext,
    reporter_dpi_awareness: Option<&'static str>,
    monitor_metadata_available: bool,
    monitors: Vec<MonitorMetadata>,
    inventory_truncated: bool,
    windows: Vec<WindowMetadata>,
}

#[derive(Serialize)]
struct MonitorMetadata {
    bounds: Rect,
    work_area: Rect,
    effective_dpi: u32,
    primary: bool,
}

#[derive(Clone, Copy, Default, Serialize)]
struct SecurityContext {
    elevated: Option<bool>,
    integrity_rid: Option<u32>,
}

impl SecurityContext {
    fn above(self, other: Self) -> bool {
        self.integrity_rid
            .zip(other.integrity_rid)
            .is_some_and(|(target, reporter)| target > reporter)
    }
}

pub(crate) fn require_embedding_access(target_pid: u32) -> io::Result<()> {
    let target = security_context(target_pid);
    let reporter = security_context(std::process::id());
    if target.above(reporter) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Windows protects this window with a higher integrity level. Choose Link without docking to keep it on the desktop.",
        ));
    }
    Ok(())
}

#[derive(Default)]
struct ProcessMetadata {
    executable_name: Option<String>,
    security: SecurityContext,
}

#[derive(Serialize)]
struct WindowMetadata {
    hwnd: String,
    process_id: u32,
    executable_name: Option<String>,
    class_name: String,
    security: SecurityContext,
    bounds: Option<Rect>,
    dpi: Option<u32>,
    dpi_awareness: Option<&'static str>,
    keyboard_language_id: Option<u16>,
    has_imm_ime: Option<bool>,
    top_level: bool,
    minimized: bool,
    cloaked: bool,
    likely_hung: bool,
    borderless_fullscreen: bool,
    layered: bool,
    no_redirection_bitmap: bool,
    display_affinity: Option<u32>,
    observations: Vec<&'static str>,
}

/// Write a local, read-only snapshot of window compatibility metadata. This command never
/// accesses WindowDock profile data, opens a desktop app, or sends messages to target windows.
pub fn diagnostics_cli(args: &[OsString]) -> Option<io::Result<()>> {
    if args
        .first()
        .is_none_or(|option| option != "--window-diagnostics")
    {
        return None;
    }
    Some(match &args[1..] {
        [path] if !path.is_empty() => export(Path::new(path), None),
        [path, option, handle] if !path.is_empty() && option == "--hwnd" => handle
            .to_str()
            .and_then(parse_hwnd)
            .ok_or_else(invalid_argument)
            .and_then(|window| export(Path::new(path), Some(window))),
        _ => Err(invalid_argument()),
    })
}

fn invalid_argument() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, USAGE)
}

fn parse_hwnd(value: &str) -> Option<HWND> {
    let value = match value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
    {
        Some(hex) => usize::from_str_radix(hex, 16).ok()?,
        None => value.parse::<usize>().ok()?,
    };
    (value != 0).then_some(value as HWND)
}

fn export(path: &Path, selected: Option<HWND>) -> io::Result<()> {
    let report = collect_report(selected)?;
    let mut json = serde_json::to_vec_pretty(&report)?;
    json.push(b'\n');
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?
        .write_all(&json)
}

fn collect_report(selected: Option<HWND>) -> io::Result<Report> {
    let reporter_security = security_context(std::process::id());
    // SAFETY: this reads the current thread's DPI context without changing it.
    let reporter_dpi_awareness = dpi_awareness(unsafe { GetThreadDpiAwarenessContext() });
    let (handles, inventory_truncated) = match selected {
        Some(window) => (vec![window], false),
        None => inventory()?,
    };
    let mut process_cache = HashMap::new();
    let windows = handles
        .into_iter()
        .filter_map(|window| inspect(window, reporter_security, &mut process_cache))
        .collect::<Vec<_>>();
    if selected.is_some() && windows.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "The selected window is unavailable.",
        ));
    }
    let displays = monitors();
    Ok(Report {
        schema_version: 1,
        windowdock_version: env!("CARGO_PKG_VERSION"),
        reporter_security,
        reporter_dpi_awareness,
        monitor_metadata_available: displays.is_ok(),
        monitors: displays
            .unwrap_or_default()
            .into_iter()
            .map(|display| MonitorMetadata {
                bounds: display.bounds,
                work_area: display.work_area,
                effective_dpi: display.dpi,
                primary: display.primary,
            })
            .collect(),
        inventory_truncated,
        windows,
    })
}

fn inventory() -> io::Result<(Vec<HWND>, bool)> {
    unsafe extern "system" fn remember(window: HWND, context: LPARAM) -> i32 {
        // SAFETY: EnumWindows runs synchronously. The callback has exclusive access to the
        // vector at this address until it returns, and the handle is queried without dereference.
        let windows = unsafe { &mut *(context as *mut Vec<HWND>) };
        // SAFETY: IsWindowVisible reads the style of the HWND supplied by EnumWindows.
        if unsafe { IsWindowVisible(window) } == 0 {
            return 1;
        }
        windows.push(window);
        i32::from(windows.len() <= MAX_WINDOWS)
    }

    let mut windows = Vec::with_capacity(MAX_WINDOWS + 1);
    // SAFETY: the vector lives for the full synchronous enumeration and Win32 retains no pointer.
    let result = unsafe { EnumWindows(Some(remember), (&raw mut windows) as LPARAM) };
    let truncated = windows.len() > MAX_WINDOWS;
    if result == 0 && !truncated {
        return Err(io::Error::last_os_error());
    }
    windows.truncate(MAX_WINDOWS);
    Ok((windows, truncated))
}

fn inspect(
    window: HWND,
    reporter: SecurityContext,
    process_cache: &mut HashMap<(u32, u64), ProcessMetadata>,
) -> Option<WindowMetadata> {
    let (pid, tid) = window_pid_tid(window);
    if pid == 0 || tid == 0 {
        return None;
    }

    let process = ProcessHandle::open(pid).ok();
    let start = process
        .as_ref()
        .and_then(|process| process.start_ticks().ok());
    let query_process = || ProcessMetadata {
        executable_name: process
            .as_ref()
            .and_then(|process| process.executable_path().ok())
            .and_then(|path| Path::new(&path).file_name()?.to_str().map(str::to_owned)),
        security: security_context(pid),
    };
    let uncached;
    let application = if let Some(start) = start {
        process_cache
            .entry((pid, start))
            .or_insert_with(query_process)
    } else {
        uncached = query_process();
        &uncached
    };

    let styles = long(window, GWL_EXSTYLE) as u32;
    let (layered, no_redirection) = (
        styles & WS_EX_LAYERED != 0,
        styles & WS_EX_NOREDIRECTIONBITMAP != 0,
    );
    let mut affinity = 0;
    // SAFETY: every call reads metadata. Window and keyboard handles are opaque and the optional
    // display-affinity output is a writable DWORD owned by this stack frame.
    let (dpi, dpi_context, keyboard, has_ime, iconic, hung, affinity) = unsafe {
        let keyboard = GetKeyboardLayout(tid);
        (
            GetDpiForWindow(window),
            GetWindowDpiAwarenessContext(window),
            keyboard,
            (!keyboard.is_null()).then(|| ImmIsIME(keyboard) != 0),
            IsIconic(window) != 0,
            IsHungAppWindow(window) != 0,
            (GetWindowDisplayAffinity(window, &mut affinity) != 0).then_some(affinity),
        )
    };
    let mut metadata = WindowMetadata {
        hwnd: format!("0x{:x}", window as usize),
        process_id: pid,
        executable_name: application.executable_name.clone(),
        class_name: window_class(window),
        security: application.security,
        bounds: window_rect(window).ok(),
        dpi: (dpi != 0).then_some(dpi),
        dpi_awareness: dpi_awareness(dpi_context),
        keyboard_language_id: (!keyboard.is_null()).then_some(keyboard as usize as u16),
        has_imm_ime: has_ime,
        top_level: top_level(window),
        minimized: iconic,
        cloaked: cloaked(window),
        likely_hung: hung,
        borderless_fullscreen: full_screen(window),
        layered,
        no_redirection_bitmap: no_redirection,
        display_affinity: affinity,
        observations: Vec::new(),
    };
    if window_pid_tid(window) != (pid, tid)
        || start.is_some_and(|earlier| {
            ProcessHandle::open(pid)
                .and_then(|process| process.start_ticks())
                .ok()
                != Some(earlier)
        })
    {
        return None;
    }
    if start.is_none() {
        metadata.observations.push("process_identity_unavailable");
    }
    if metadata.security.above(reporter) {
        metadata.observations.push("higher_target_integrity");
    } else if reporter.elevated == Some(false) && metadata.security.elevated == Some(true) {
        metadata.observations.push("elevated_target");
    }
    if metadata.no_redirection_bitmap || metadata.layered {
        metadata.observations.push("compositor_sensitive_style");
    }
    if metadata
        .display_affinity
        .is_some_and(|affinity| affinity != 0)
    {
        metadata.observations.push("display_affinity_restriction");
    }
    if metadata.borderless_fullscreen || metadata.likely_hung {
        metadata.observations.push("window_state_may_limit_docking");
    }
    Some(metadata)
}

fn dpi_awareness(context: DPI_AWARENESS_CONTEXT) -> Option<&'static str> {
    if context.is_null() {
        return None;
    }
    [
        (DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, "per_monitor_v2"),
        (DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE, "per_monitor"),
        (DPI_AWARENESS_CONTEXT_SYSTEM_AWARE, "system"),
        (
            DPI_AWARENESS_CONTEXT_UNAWARE_GDISCALED,
            "unaware_gdi_scaled",
        ),
        (DPI_AWARENESS_CONTEXT_UNAWARE, "unaware"),
    ]
    .into_iter()
    // SAFETY: Win32 interprets both context handles as opaque values.
    .find(|&(known, _)| unsafe { AreDpiAwarenessContextsEqual(context, known) } != 0)
    .map(|(_, label)| label)
}

fn security_context(pid: u32) -> SecurityContext {
    // SAFETY: the process is opened only for limited metadata queries and the new handle is not inherited.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return SecurityContext::default();
    }
    // SAFETY: OpenProcess returned a new, non-null process handle owned by this call.
    let process = unsafe { OwnedHandle::from_raw_handle(process) };
    let mut token: HANDLE = null_mut();
    // SAFETY: the process handle remains open and Win32 writes a query-only token into `token`.
    if unsafe { OpenProcessToken(process.as_raw_handle(), TOKEN_QUERY, &mut token) } == 0 {
        return SecurityContext::default();
    }
    // SAFETY: OpenProcessToken succeeded and transferred a new token handle to this call.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let mut elevated = TOKEN_ELEVATION::default();
    let mut length = 0;
    // SAFETY: TOKEN_ELEVATION is the correct structure for TokenElevation with a writable result length.
    let known = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenElevation,
            (&raw mut elevated).cast(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut length,
        ) != 0
    };
    SecurityContext {
        elevated: known.then_some(elevated.TokenIsElevated != 0),
        integrity_rid: integrity_rid(token.as_raw_handle()),
    }
}

fn integrity_rid(token: HANDLE) -> Option<u32> {
    // Alignment covers TOKEN_MANDATORY_LABEL. The fixed buffer fits the label and a Win32 SID.
    let mut buffer = [0_usize; 32];
    let pointer = buffer.as_mut_ptr();
    let mut length = 0;
    // SAFETY: the query handle is retained by the caller and the provided byte capacity matches
    // the aligned buffer. On success Win32 stores a label followed by its SID in the buffer.
    if unsafe {
        GetTokenInformation(
            token,
            TokenIntegrityLevel,
            pointer.cast(),
            size_of_val(&buffer) as u32,
            &mut length,
        )
    } == 0
        || !(size_of::<TOKEN_MANDATORY_LABEL>()..=size_of_val(&buffer)).contains(&(length as usize))
    {
        return None;
    }
    // SAFETY: a successful query filled a correctly sized and aligned TOKEN_MANDATORY_LABEL.
    let sid = unsafe { (*pointer.cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid };
    // The SID header is eight bytes and is followed by 32-bit subauthorities.
    let remaining = (length as usize).checked_sub(sid.addr().checked_sub(pointer.addr())?)?;
    if remaining < 8 || sid.addr() % align_of::<u32>() != 0 {
        return None;
    }
    // SAFETY: the kernel-supplied SID points within the label allocation with room for its header.
    let count = u32::from(unsafe { *GetSidSubAuthorityCount(sid) });
    if count == 0 || remaining < 8 + count as usize * size_of::<u32>() {
        return None;
    }
    // SAFETY: index count - 1 is in range, with a fully contained and aligned subauthority.
    Some(unsafe { *GetSidSubAuthority(sid, count - 1) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_accept_decimal_and_hex_without_zero_or_overflow() {
        assert_eq!(parse_hwnd("4864").unwrap() as usize, 0x1300);
        assert_eq!(parse_hwnd("0x1300").unwrap() as usize, 0x1300);
        for invalid in ["0", "0x0", "-1", "null", "0x", "0x1FFFFFFFFFFFFFFFF"] {
            assert!(parse_hwnd(invalid).is_none());
        }
    }

    #[test]
    fn reporter_can_read_its_own_token_without_privilege_changes() {
        let security = security_context(std::process::id());
        assert!(security.elevated.is_some());
        assert!(security.integrity_rid.is_some());
    }

    #[test]
    fn integrity_preflight_requires_a_known_higher_target() {
        let standard = SecurityContext {
            elevated: Some(false),
            integrity_rid: Some(0x2000),
        };
        let elevated = SecurityContext {
            elevated: Some(true),
            integrity_rid: Some(0x3000),
        };
        let unknown = SecurityContext::default();
        assert!(elevated.above(standard));
        assert!(!standard.above(elevated));
        assert!(!standard.above(standard));
        assert!(!unknown.above(standard));
        assert!(!elevated.above(unknown));
    }

    #[test]
    fn exports_a_metadata_only_report_and_preserves_existing_files() {
        let output = std::env::temp_dir().join(format!("windowdock-{}.json", uuid::Uuid::new_v4()));
        let args = [
            "--window-diagnostics".into(),
            output.clone().into_os_string(),
        ];
        diagnostics_cli(&args).unwrap().unwrap();
        let payload = std::fs::read(&output);
        let retry = diagnostics_cli(&args).unwrap();
        std::fs::remove_file(output).unwrap();
        assert_eq!(retry.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        let report: serde_json::Value = serde_json::from_slice(&payload.unwrap()).unwrap();
        assert_eq!(report["schema_version"], 1);
        for window in report["windows"].as_array().unwrap() {
            assert!(window.get("hwnd").is_some());
            for excluded in ["title", "executable_path", "command_line", "contents"] {
                assert!(window.get(excluded).is_none());
            }
        }
    }
}
