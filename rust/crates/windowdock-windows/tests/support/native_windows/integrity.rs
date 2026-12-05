use std::{
    ffi::OsStr,
    io,
    os::windows::{
        ffi::OsStrExt as _,
        io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle},
    },
    ptr::{null, null_mut},
};

use serde_json::Value;
use windowdock_windows::{DockHost, Rect, WindowHandle, candidate_for};
use windows_sys::Win32::{
    Foundation::{ERROR_PRIVILEGE_NOT_HELD, HANDLE, HWND, WAIT_OBJECT_0, WAIT_TIMEOUT},
    Security::{
        CreateRestrictedToken, CreateWellKnownSid, DISABLE_MAX_PRIVILEGE, SECURITY_MAX_SID_SIZE,
        SetTokenInformation, TOKEN_ADJUST_DEFAULT, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE,
        TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenIntegrityLevel, WinLowLabelSid,
    },
    System::Threading::{
        CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW, GetCurrentProcess,
        GetExitCodeProcess, OpenProcessToken, PROCESS_INFORMATION, STARTUPINFOW, TerminateProcess,
        WaitForSingleObject,
    },
    UI::WindowsAndMessaging::{GA_PARENT, GetAncestor, GetPropW, IsWindowVisible},
};

use super::{EDITOR_TITLE, owner, rect, styles};

const LOW_INTEGRITY_RID: u64 = 0x1000;
// The SID is used as a mandatory integrity label rather than a membership group.
const SE_GROUP_INTEGRITY: u32 = 0x20;

pub(super) fn run(window: WindowHandle, report: &Value) -> io::Result<()> {
    let target_rid = report["security"]["integrity_rid"]
        .as_u64()
        .expect("the test window's integrity level");
    assert!(
        target_rid > LOW_INTEGRITY_RID,
        "the fixture target must be above low integrity"
    );
    let target = candidate_for(window, true).expect("available integrity fixture target");
    let before = snapshot(window);
    let token = low_integrity_token()?;
    let Some(child) = start_restricted_child(&token, window, target.process_id)? else {
        println!(
            "SKIP higher-integrity fixture: the runner lacks a process creation privilege required by CreateProcessAsUserW (Windows error 1314)"
        );
        return Ok(());
    };
    assert_eq!(
        child.wait()?,
        0,
        "restricted child did not reach the higher-integrity preflight (20 = target unavailable, 21 = host unavailable, 22 = unexpected attach error, 23 = attach succeeded)"
    );
    assert_eq!(snapshot(window), before);
    println!(
        "PASS low-integrity host rejects a higher-integrity fixture with ownership, styles, geometry and visibility preserved"
    );
    Ok(())
}

pub(crate) fn restricted_attach(window: WindowHandle, pid: u32) -> i32 {
    let Some(target) = candidate_for(window, true).filter(|window| {
        window.process_id == pid
            && window.class_name == "WindowDock.Test.ForeignWindow"
            && window.title == EDITOR_TITLE
    }) else {
        return 20;
    };
    let host = super::super::window(
        "WindowDock hidden restricted host",
        50,
        50,
        420,
        260,
        null_mut(),
    );
    let Ok(mut backend) = DockHost::new(WindowHandle(host.0 as isize)) else {
        return 21;
    };
    match backend.attach(&target) {
        Err(error)
            if error.kind() == io::ErrorKind::PermissionDenied
                && error.to_string().contains("with a higher integrity level")
                && backend.workspace_host(window).is_none() =>
        {
            0
        }
        Err(_) => 22,
        Ok(()) => 23,
    }
}

#[derive(Debug, Eq, PartialEq)]
struct WindowState {
    owner: WindowHandle,
    parent: HWND,
    styles: (i32, i32),
    bounds: Rect,
    visible: bool,
    claim: HANDLE,
}

fn snapshot(window: WindowHandle) -> WindowState {
    let hwnd = window.0 as HWND;
    // SAFETY: the target window is owned by the live, test-created fixture process. These calls
    // read its state. The claim is an opaque property value and is never dereferenced.
    let (parent, visible, claim) = unsafe {
        (
            GetAncestor(hwnd, GA_PARENT),
            IsWindowVisible(hwnd) != 0,
            GetPropW(hwnd, windows_sys::w!("WindowDock.Rust.Claim")),
        )
    };
    WindowState {
        owner: owner(window),
        parent,
        styles: styles(window),
        bounds: rect(hwnd),
        visible,
        claim,
    }
}

fn low_integrity_token() -> io::Result<OwnedHandle> {
    let mut current = null_mut();
    // SAFETY: the pseudo-handle addresses the current test process and the output is writable.
    let queried = unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_DEFAULT,
            &mut current,
        )
    };
    if queried == 0 {
        return Err(win32_error("OpenProcessToken"));
    }
    // SAFETY: OpenProcessToken transferred a new token handle after success.
    let current = unsafe { OwnedHandle::from_raw_handle(current) };
    let mut restricted = null_mut();
    // SAFETY: the source token is live and every optional list has zero elements. The API only
    // removes privileges from the duplicate and returns its handle to this fixture.
    let created = unsafe {
        CreateRestrictedToken(
            current.as_raw_handle(),
            DISABLE_MAX_PRIVILEGE,
            0,
            null(),
            0,
            null(),
            0,
            null(),
            &mut restricted,
        )
    };
    if created == 0 {
        return Err(win32_error("CreateRestrictedToken"));
    }
    // SAFETY: CreateRestrictedToken transferred a new, restricted token handle after success.
    let restricted = unsafe { OwnedHandle::from_raw_handle(restricted) };
    #[repr(C)]
    struct MandatoryLabel {
        label: TOKEN_MANDATORY_LABEL,
        sid: [usize; (SECURITY_MAX_SID_SIZE as usize).div_ceil(size_of::<usize>())],
    }
    let mut data = MandatoryLabel {
        label: TOKEN_MANDATORY_LABEL::default(),
        sid: Default::default(),
    };
    let mut length = size_of_val(&data.sid) as u32;
    let sid = data.sid.as_mut_ptr().cast();
    // SAFETY: this built-in SID needs no domain, and the aligned buffer holds the maximum Win32 SID.
    if unsafe { CreateWellKnownSid(WinLowLabelSid, null_mut(), sid, &mut length) } == 0 {
        return Err(win32_error("CreateWellKnownSid"));
    }
    data.label.Label.Sid = sid;
    data.label.Label.Attributes = SE_GROUP_INTEGRITY;
    // SAFETY: the label and its SID are contiguous, initialized, and alive through this call.
    // The operation applies Low integrity only to the fixture's restricted token.
    let lowered = unsafe {
        SetTokenInformation(
            restricted.as_raw_handle(),
            TokenIntegrityLevel,
            (&raw const data).cast(),
            size_of::<TOKEN_MANDATORY_LABEL>() as u32 + length,
        )
    };
    if lowered == 0 {
        return Err(win32_error("SetTokenInformation(TokenIntegrityLevel)"));
    }
    Ok(restricted)
}

fn start_restricted_child(
    token: &OwnedHandle,
    window: WindowHandle,
    pid: u32,
) -> io::Result<Option<RestrictedChild>> {
    let executable = std::env::current_exe()?;
    let path: Vec<u16> = executable.as_os_str().encode_wide().chain([0]).collect();
    let mut command: Vec<u16> = std::iter::once(u16::from(b'"'))
        .chain(executable.as_os_str().encode_wide())
        .chain(format!("\" --fixture-restricted-attach {} {pid}", window.0).encode_utf16())
        .chain([0])
        .collect();
    let system_root = std::env::var_os("SystemRoot")
        .ok_or_else(|| io::Error::other("SystemRoot is unavailable"))?;
    let environment: Vec<u16> = OsStr::new("SystemRoot=")
        .encode_wide()
        .chain(system_root.encode_wide())
        .chain([0, 0])
        .collect();
    // The trusted runner's own fixture windows are on the ordinary interactive desktop.
    let mut desktop: Vec<u16> = "WinSta0\\Default".encode_utf16().chain([0]).collect();
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        lpDesktop: desktop.as_mut_ptr(),
        ..Default::default()
    };
    let mut process = PROCESS_INFORMATION::default();
    // SAFETY: execute this exact test binary with the fixture's restricted token. Strings, the
    // double-NUL environment and startup structures remain live. No handles are inherited.
    let started = unsafe {
        CreateProcessAsUserW(
            token.as_raw_handle(),
            path.as_ptr(),
            command.as_mut_ptr(),
            null(),
            null(),
            0,
            CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT,
            environment.as_ptr().cast(),
            null(),
            &startup,
            &mut process,
        )
    };
    if started == 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_PRIVILEGE_NOT_HELD as i32) {
            return Ok(None);
        }
        return Err(io::Error::other(format!("CreateProcessAsUserW: {error}")));
    }
    // SAFETY: CreateProcessAsUserW transferred ownership of the exact fixture's handles.
    let (child, _thread) = unsafe {
        (
            RestrictedChild(OwnedHandle::from_raw_handle(process.hProcess)),
            OwnedHandle::from_raw_handle(process.hThread),
        )
    };
    Ok(Some(child))
}

struct RestrictedChild(OwnedHandle);

impl RestrictedChild {
    fn wait(&self) -> io::Result<u32> {
        let child = self.0.as_raw_handle();
        // SAFETY: the process handle remains open until this fixture wrapper is dropped.
        match unsafe { WaitForSingleObject(child, 8_000) } {
            WAIT_OBJECT_0 => {}
            WAIT_TIMEOUT => {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Restricted fixture did not exit",
                ));
            }
            _ => return Err(win32_error("WaitForSingleObject")),
        }
        let mut code = 0;
        // SAFETY: the child is signaled and Win32 writes one DWORD to our stack.
        if unsafe { GetExitCodeProcess(child, &mut code) } == 0 {
            return Err(win32_error("GetExitCodeProcess"));
        }
        Ok(code)
    }
}

impl Drop for RestrictedChild {
    fn drop(&mut self) {
        let child = self.0.as_raw_handle();
        // SAFETY: terminate only the exact test child if it has not exited.
        unsafe {
            if WaitForSingleObject(child, 0) == WAIT_TIMEOUT {
                TerminateProcess(child, 1);
                WaitForSingleObject(child, 1000);
            }
        }
    }
}

fn win32_error(operation: &str) -> io::Error {
    io::Error::other(format!("{operation}: {}", io::Error::last_os_error()))
}
