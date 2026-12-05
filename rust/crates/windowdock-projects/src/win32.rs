use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use base64::Engine;
use windowdock_profile::new_id;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_BROKEN_PIPE, ERROR_PIPE_NOT_CONNECTED, FILETIME, HANDLE, RPC_E_CHANGED_MODE,
    WAIT_TIMEOUT,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
    CoInitializeEx, CoUninitialize, IPersistFile, STGM_READ,
};
use windows::Win32::System::Pipes::PeekNamedPipe;
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::System::Threading::{
    GetProcessId, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, WaitForSingleObject,
};
use windows::Win32::UI::Shell::{
    IShellLinkW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    ShellExecuteExW, ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{Error, Interface, PCWSTR, w};

use crate::launch::{PreparedLaunch, configure_environment};
use crate::models::{is_shortcut_path, validate_shortcut};
use crate::recovery::ProcessIdentity;

const FILETIME_TO_DOTNET: i64 = 504_911_232_000_000_000;

pub(crate) fn start_process(launch: &PreparedLaunch) -> io::Result<Option<ProcessIdentity>> {
    if launch.is_shortcut {
        if launch.keep_shortcut_directory {
            return open_shortcut(&launch.program);
        }
        let directory = ShortcutDirectory::new()?;
        let working_copy = directory.0.join("launcher.lnk");
        project_shortcut_copy(&launch.program, &launch.directory, &working_copy)?;
        return open_shortcut(&working_copy);
    }

    let mut command = if launch.provider_shim {
        let powershell = system_directory()?
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe");
        let mut command = Command::new(powershell);
        let script = "$arguments = @(ConvertFrom-Json -InputObject $env:WINDOWDOCK_RESUME_ARGS); & $env:WINDOWDOCK_RESUME_PROGRAM @arguments";
        let encoded = base64::engine::general_purpose::STANDARD.encode(
            script
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        );
        command.args([
            "-NoLogo",
            "-NoProfile",
            "-NoExit",
            "-EncodedCommand",
            &encoded,
        ]);
        command
    } else {
        let mut command = Command::new(&launch.program);
        // The saved Windows command line already owns its quoting. Rust passes it as-is.
        if !launch.arguments.is_empty() {
            command.raw_arg(&launch.arguments);
        }
        command
    };
    configure_environment(&mut command, launch);
    if launch.provider_shim {
        let arguments = launch
            .arguments
            .split_ascii_whitespace()
            .collect::<Vec<_>>();
        command.env("WINDOWDOCK_RESUME_PROGRAM", &launch.program);
        command.env("WINDOWDOCK_RESUME_ARGS", serde_json::to_string(&arguments)?);
    }
    let child = command.spawn()?;
    let identity = ProcessIdentity {
        pid: child.id(),
        start_ticks: creation_time(HANDLE(child.as_raw_handle())).unwrap_or_default(),
    };
    Ok(Some(identity))
}

pub fn project_shortcut_copy(source: &Path, workdir: &Path, destination: &Path) -> io::Result<()> {
    validate_shortcut(source)?;
    if !workdir.is_absolute() || !workdir.is_dir() || !is_shortcut_path(destination) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "The shortcut copy requires valid absolute paths.",
        ));
    }
    match destination.symlink_metadata() {
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "The shortcut copy already exists.",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(error),
    }
    let source = wide(source)?;
    let workdir = wide(workdir)?;
    let destination = wide(destination)?;
    with_sta(|| {
        // SAFETY: COM is initialized on this thread. ShellLink is an in-process COM class.
        let link: IShellLinkW = unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }
            .map_err(windows_error)?;
        let persisted = link.cast::<IPersistFile>().map_err(windows_error)?;
        // SAFETY: all inputs are NUL-terminated UTF-16 paths. The original is opened
        // for reading and only the independent copy is saved.
        let result = unsafe {
            persisted
                .Load(PCWSTR(source.as_ptr()), STGM_READ)
                .map_err(windows_error)?;
            link.SetWorkingDirectory(PCWSTR(workdir.as_ptr()))
                .map_err(windows_error)?;
            persisted.Save(PCWSTR(destination.as_ptr()), false)
        };
        result.map_err(windows_error)
    })
}

pub(crate) fn open_shortcut(path: &Path) -> io::Result<Option<ProcessIdentity>> {
    validate_shortcut(path)?;
    let path = wide(path)?;
    with_sta(|| {
        let mut info = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
            lpVerb: w!("open"),
            lpFile: PCWSTR(path.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        // SAFETY: info is fully initialized, the file path is live throughout the
        // synchronous invocation and the shell owns resolution of the original .lnk.
        unsafe { ShellExecuteExW(&mut info) }.map_err(windows_error)?;
        if info.hProcess.is_invalid() {
            return Ok(None);
        }
        let process = OwnedProcess(info.hProcess);
        // SAFETY: ShellExecuteEx returned an owned process handle.
        let pid = unsafe { GetProcessId(process.0) };
        Ok((pid != 0).then(|| ProcessIdentity {
            pid,
            start_ticks: creation_time(process.0).unwrap_or_default(),
        }))
    })
}

pub(crate) fn query_process(pid: u32) -> Option<ProcessIdentity> {
    if pid == 0 {
        return None;
    }
    // SAFETY: OpenProcess takes a scalar PID and returns an owned handle on success.
    let process = OwnedProcess(
        unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                false,
                pid,
            )
        }
        .ok()?,
    );
    // SAFETY: the retained process handle has synchronize access. Zero never blocks.
    if unsafe { WaitForSingleObject(process.0, 0) } != WAIT_TIMEOUT {
        return None;
    }
    Some(ProcessIdentity {
        pid,
        start_ticks: creation_time(process.0).ok()?,
    })
}

pub(crate) fn available_pipe_bytes(pipe: &impl AsRawHandle) -> io::Result<usize> {
    let mut available = 0;
    // SAFETY: the caller retains the only read end used by this collector. Peek
    // writes to one initialized DWORD; no buffer is supplied or consumed.
    let result = unsafe {
        PeekNamedPipe(
            HANDLE(pipe.as_raw_handle()),
            None,
            0,
            None,
            Some(&mut available),
            None,
        )
    }
    .map_err(windows_error);
    match result {
        Ok(()) => Ok(available as usize),
        Err(error) if matches!(error.raw_os_error(), Some(code) if code == ERROR_BROKEN_PIPE.0 as i32 || code == ERROR_PIPE_NOT_CONNECTED.0 as i32) => {
            Ok(0)
        }
        Err(error) => Err(error),
    }
}

fn creation_time(process: HANDLE) -> io::Result<i64> {
    let mut created = FILETIME::default();
    let mut exited = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: callers supply a live process handle. All outputs have writable FILETIME storage.
    unsafe { GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user) }
        .map_err(windows_error)?;
    let ticks = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
    i64::try_from(ticks)
        .ok()
        .and_then(|ticks| ticks.checked_add(FILETIME_TO_DOTNET))
        .ok_or_else(|| io::Error::other("The process creation time is invalid."))
}

fn system_directory() -> io::Result<PathBuf> {
    let mut buffer = vec![0; 32768];
    // SAFETY: the buffer is writable, and the crate passes its length to GetSystemDirectoryW.
    let len = unsafe { GetSystemDirectoryW(Some(&mut buffer)) } as usize;
    if len == 0 || len >= buffer.len() {
        return Err(io::Error::last_os_error());
    }
    Ok(std::ffi::OsString::from_wide(&buffer[..len]).into())
}

fn wide(path: &Path) -> io::Result<Vec<u16>> {
    let mut wide = path.as_os_str().encode_wide().collect::<Vec<_>>();
    if wide.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "The file path contains an invalid character.",
        ));
    }
    wide.push(0);
    Ok(wide)
}

fn with_sta<T: Send>(action: impl FnOnce() -> io::Result<T> + Send) -> io::Result<T> {
    // SAFETY: the reserved parameter is null and a successful result is paired with
    // CoUninitialize on this same thread.
    let initialized =
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
    if initialized == RPC_E_CHANGED_MODE {
        return std::thread::scope(|scope| {
            scope
                .spawn(move || with_sta(action))
                .join()
                .map_err(|_| io::Error::other("The shortcut worker stopped."))?
        });
    }
    initialized.ok().map_err(windows_error)?;
    let _apartment = Apartment;
    action()
}

fn windows_error(error: Error) -> io::Error {
    let code = error.code().0 as u32;
    if code & 0xffff_0000 == 0x8007_0000 {
        io::Error::from_raw_os_error((code & 0xffff) as i32)
    } else {
        io::Error::other(error.to_string())
    }
}

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: only constructed after successful CoInitializeEx on the current thread.
        unsafe { CoUninitialize() };
    }
}

struct OwnedProcess(HANDLE);

impl Drop for OwnedProcess {
    fn drop(&mut self) {
        // SAFETY: this wrapper owns the non-null handle returned by a Win32 call.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

struct ShortcutDirectory(PathBuf);

impl ShortcutDirectory {
    fn new() -> io::Result<Self> {
        let path = std::env::temp_dir().join(format!("WindowDock-{}", new_id()));
        std::fs::create_dir(&path)?;
        Ok(Self(path))
    }
}

impl Drop for ShortcutDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.0.join("launcher.lnk"));
        let _ = std::fs::remove_dir(&self.0);
    }
}
