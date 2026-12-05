use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::{
    ffi::{OsStrExt, OsStringExt},
    fs::{MetadataExt, OpenOptionsExt},
};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_INVALID_PARAMETER, ERROR_NO_MORE_FILES, FILETIME, HANDLE, HWND,
    INVALID_HANDLE_VALUE, LPARAM, WAIT_OBJECT_0,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_SHARE_READ, FILE_SHARE_WRITE, GetFileVersionInfoSizeW, GetFileVersionInfoW,
    MOVEFILE_WRITE_THROUGH, MoveFileExW, VerQueryValueW,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW, WaitForSingleObject,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GA_ROOT, GetAncestor, GetClassNameW, GetPropW, GetWindowThreadProcessId,
    IsHungAppWindow, IsWindowVisible, PostMessageW, RemovePropW, SetPropW, WM_CLOSE,
};
use windows_sys::w;

use crate::archive::{normalized, open_plain};
use crate::release::{invalid, package_version};

pub(crate) const LOCK_NAME: &str = ".windowdock-update.lock";
const READY: *const u16 = w!("WindowDock.PortableUpdateReady");
const WINDOWS_EPOCH_TICKS: i64 = 504_911_232_000_000_000;

pub(crate) fn pin_directory(path: &Path) -> io::Result<File> {
    let handle = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let metadata = handle.metadata()?;
    if !metadata.is_dir() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(invalid(
            "A portable install path contains a linked or non-directory entry.",
        ));
    }
    Ok(handle)
}

pub(crate) fn move_new(source: &Path, target: &Path) -> io::Result<()> {
    let source = wide(source.as_os_str())?;
    let target = wide(target.as_os_str())?;
    // SAFETY: Both strings are terminated Windows paths. The call borrows them only
    // during the operation, and does not replace an existing destination.
    if unsafe { MoveFileExW(source.as_ptr(), target.as_ptr(), MOVEFILE_WRITE_THROUGH) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub(crate) fn close_installed_processes(image: &Path, allow_close: bool) -> io::Result<()> {
    let processes = installed_processes(image)?;
    if !allow_close && !processes.is_empty() {
        return Err(io::Error::other(
            "Close the old WindowDock before migrating its installation.",
        ));
    }
    for (pid, process) in &processes {
        // SAFETY: The still-open handle identifies the process matched by its full image path.
        if unsafe { WaitForSingleObject(process.0, 0) } != WAIT_OBJECT_0 {
            close_replacement_window(*pid);
        }
    }
    let deadline = Instant::now() + Duration::from_secs(15);
    for (_, process) in processes {
        let millis = deadline
            .saturating_duration_since(Instant::now())
            .as_millis() as u32;
        // SAFETY: The process handle grants synchronization access and the wait is bounded.
        if unsafe { WaitForSingleObject(process.0, millis) } != WAIT_OBJECT_0 {
            return Err(io::Error::other(
                "WindowDock is still running. Close it and retry.",
            ));
        }
    }
    Ok(())
}

fn installed_processes(image: &Path) -> io::Result<Vec<(u32, OwnedProcess)>> {
    let name = image
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or_else(|| invalid("The installed executable name is invalid."))?;
    // SAFETY: TH32CS_SNAPPROCESS enumerates only process metadata and returns an owned handle.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let snapshot = OwnedProcess(snapshot);
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: The live snapshot and size-initialized entry belong to this function.
    let mut next = unsafe { Process32FirstW(snapshot.0, &mut entry) };
    let mut matching = Vec::new();
    while next != 0 {
        let end = entry
            .szExeFile
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(entry.szExeFile.len());
        let entry_name = String::from_utf16_lossy(&entry.szExeFile[..end]);
        let pid = entry.th32ProcessID;
        if entry_name.to_uppercase() == name.to_uppercase()
            && let Some(process) = open_process(pid)?
            && same_image(image, &process_image(process.0)?)
        {
            matching.push((pid, process));
        }
        // SAFETY: Both values remain live and writable as above.
        next = unsafe { Process32NextW(snapshot.0, &mut entry) };
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() != Some(ERROR_NO_MORE_FILES as i32) {
        return Err(error);
    }
    Ok(matching)
}

pub fn in_progress(executable: &Path) -> bool {
    let Some(parent) = executable.parent() else {
        return false;
    };
    match std::fs::File::open(parent.join(LOCK_NAME)) {
        Err(error) => matches!(error.raw_os_error(), Some(32 | 33)),
        Ok(_) => false,
    }
}

pub fn mark_update_ready(window: isize) -> bool {
    let window = window as HWND;
    let current = std::process::id();
    if window.is_null()
        || owner(window) != Some(current)
        || !std::env::current_exe().is_ok_and(|path| in_progress(&path))
    {
        return false;
    }
    // SAFETY: this is a top-level window owned by the current process. The
    // property value is only an integer process ID and is never dereferenced.
    unsafe { SetPropW(window, READY, current as usize as HANDLE) != 0 }
}

pub fn clear_update_ready(window: isize) {
    let window = window as HWND;
    if owner(window) == Some(std::process::id()) {
        // SAFETY: this window is owned by the current process.
        unsafe { RemovePropW(window, READY) };
    }
}

/// Compatibility for older update workers that queried just the restarted HWND.
/// Only probes without a profile override may enter this fallback.
pub fn legacy_probe(args: &[impl AsRef<OsStr>], profile_override: Option<&OsStr>) -> bool {
    if profile_override.is_some_and(|profile| !profile.to_string_lossy().trim().is_empty()) {
        return false;
    }
    let [status, probe, flag, window] = args else {
        return false;
    };
    if status.as_ref() != "--agent-status" || probe.as_ref() != "probe" || flag.as_ref() != "--hwnd"
    {
        return false;
    }
    let Some(window) = window
        .as_ref()
        .to_str()
        .and_then(|window| window.parse::<isize>().ok())
    else {
        return false;
    };
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    if !in_progress(&exe) {
        return false;
    }
    let handle = window as HWND;
    let Some(pid) = owner(handle) else {
        return false;
    };
    if !top_level_ready(handle, pid) {
        return false;
    }
    let Ok(Some(process)) = open_process(pid) else {
        return false;
    };
    let Ok(image) = process_image(process.0) else {
        return false;
    };
    same_image(&exe, &image) && top_level_ready(handle, pid)
}

pub(crate) fn current_process_start() -> io::Result<i64> {
    // SAFETY: this process pseudo-handle is always valid and is not closed.
    process_start(unsafe { GetCurrentProcess() })
}

pub(crate) fn wait_old_process(
    pid: u32,
    start: i64,
    image: &Path,
    timeout: Duration,
) -> io::Result<()> {
    let Some(process) = open_process(pid)? else {
        return Ok(());
    };
    if process_start(process.0)? != start || !same_image(image, &process_image(process.0)?) {
        return Err(invalid("The previous WindowDock process identity changed."));
    }
    let millis = timeout.as_millis().min(u128::from(u32::MAX - 1)) as u32;
    // SAFETY: the retained process handle has synchronize access and the
    // bounded wait completes as soon as the process exits.
    if unsafe { WaitForSingleObject(process.0, millis) } == WAIT_OBJECT_0 {
        Ok(())
    } else {
        Err(io::Error::other(
            "The previous WindowDock instance did not finish shutting down.",
        ))
    }
}

pub(crate) fn wait_ready(child: &mut Child, timeout: Duration) -> io::Result<()> {
    let expires = Instant::now() + timeout;
    while Instant::now() < expires {
        if child.try_wait()?.is_some() {
            break;
        }
        if !window_for_process(child.id(), true, false).is_null() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(io::Error::other(
        "The updated WindowDock did not finish opening.",
    ))
}

pub(crate) fn close_replacement_window(pid: u32) -> bool {
    let window = window_for_process(pid, false, true);
    if owner(window) != Some(pid) {
        return false;
    }
    // SAFETY: this is the matched top-level window of the directly started child.
    // WM_CLOSE has no pointers or payload and lets that instance shut down normally.
    unsafe { PostMessageW(window, WM_CLOSE, 0, 0) != 0 }
}

struct Lookup {
    pid: u32,
    require_ready: bool,
    require_primary: bool,
    result: HWND,
}

fn window_for_process(pid: u32, require_ready: bool, require_primary: bool) -> HWND {
    let mut lookup = Lookup {
        pid,
        require_ready,
        require_primary,
        result: std::ptr::null_mut(),
    };
    // SAFETY: EnumWindows runs the callback synchronously and never retains the
    // pointer to this Lookup. No other thread accesses this state.
    unsafe { EnumWindows(Some(find_window), (&mut lookup as *mut Lookup) as LPARAM) };
    lookup.result
}

unsafe extern "system" fn find_window(window: HWND, state: LPARAM) -> i32 {
    // SAFETY: window_for_process supplies a writable pointer to its scoped Lookup.
    let lookup = unsafe { &mut *(state as *mut Lookup) };
    if owner(window) != Some(lookup.pid) {
        return 1;
    }
    // SAFETY: this HWND is supplied by EnumWindows. These queries take no pointers.
    if unsafe { IsWindowVisible(window) == 0 }
        || lookup.require_ready && !top_level_ready(window, lookup.pid)
        || lookup.require_primary && !primary_window(window)
    {
        return 1;
    }
    lookup.result = window;
    0
}

fn primary_window(window: HWND) -> bool {
    let mut buffer = [0; 64];
    // SAFETY: The stack buffer has room for the declared capacity. The window
    // comes from EnumWindows and a stale window makes the query fail.
    let count = unsafe { GetClassNameW(window, buffer.as_mut_ptr(), buffer.len() as i32) };
    count > 0
        && buffer[..count as usize]
            .iter()
            .copied()
            .eq("WindowDock.Rust.Desktop".encode_utf16())
}

fn top_level_ready(window: HWND, pid: u32) -> bool {
    if window.is_null() || owner(window) != Some(pid) {
        return false;
    }
    // SAFETY: the handle was verified just above. Stale handles cause the
    // window query to fail rather than access memory in the process.
    unsafe {
        GetAncestor(window, GA_ROOT) == window
            && GetPropW(window, READY) as usize == pid as usize
            && IsHungAppWindow(window) == 0
    }
}

fn owner(window: HWND) -> Option<u32> {
    if window.is_null() {
        return None;
    }
    let mut pid = 0;
    // SAFETY: the output is a writable DWORD and no pointer is retained.
    let thread = unsafe { GetWindowThreadProcessId(window, &mut pid) };
    (thread != 0 && pid != 0).then_some(pid)
}

struct OwnedProcess(HANDLE);

impl Drop for OwnedProcess {
    fn drop(&mut self) {
        // SAFETY: only successful OpenProcess handles are wrapped and owned.
        unsafe { CloseHandle(self.0) };
    }
}

fn open_process(id: u32) -> io::Result<Option<OwnedProcess>> {
    // SAFETY: Windows validates this scalar process ID and returns an owned handle.
    let handle = unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            0,
            id,
        )
    };
    if !handle.is_null() {
        return Ok(Some(OwnedProcess(handle)));
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) {
        Ok(None)
    } else {
        Err(error)
    }
}

fn process_start(handle: HANDLE) -> io::Result<i64> {
    let mut creation = FILETIME::default();
    let mut exit = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: the caller keeps the process handle live and each output is writable.
    if unsafe { GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let ticks = (u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime);
    i64::try_from(ticks)
        .ok()
        .and_then(|ticks| ticks.checked_add(WINDOWS_EPOCH_TICKS))
        .ok_or_else(|| invalid("The WindowDock process creation time is invalid."))
}

fn process_image(handle: HANDLE) -> io::Result<PathBuf> {
    let mut buffer = vec![0; 32768];
    let mut length = buffer.len() as u32;
    // SAFETY: the handle was opened with query access and the buffer and length
    // remain writable until the call returns.
    if unsafe { QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut length) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(std::ffi::OsString::from_wide(&buffer[..length as usize]).into())
}

fn same_image(first: &Path, second: &Path) -> bool {
    first
        .canonicalize()
        .ok()
        .zip(second.canonicalize().ok())
        .is_some_and(|(first, second)| normalized(&first) == normalized(&second))
}

pub fn product_version(path: &Path) -> io::Result<String> {
    let mut file = open_plain(path)?;
    validate_x64_pe(&mut file)?;
    let name = wide(path.as_os_str())?;
    let mut unused = 0;
    // SAFETY: the terminated path and writable dummy DWORD remain valid.
    let size = unsafe { GetFileVersionInfoSizeW(name.as_ptr(), &mut unused) };
    if size == 0 || size > 1024 * 1024 {
        return Err(invalid(
            "The update executable has no valid version resource.",
        ));
    }
    let mut data = vec![0; size as usize];
    // SAFETY: size is the OS-returned version-resource size and the writable
    // output buffer has exactly that many bytes.
    if unsafe { GetFileVersionInfoW(name.as_ptr(), 0, size, data.as_mut_ptr().cast()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut languages = queried(&data, w!("\\VarFileInfo\\Translation"), false)
        .unwrap_or_default()
        .as_chunks::<4>()
        .0
        .iter()
        .map(|pair| {
            (
                u16::from_le_bytes([pair[0], pair[1]]),
                u16::from_le_bytes([pair[2], pair[3]]),
            )
        })
        .collect::<Vec<_>>();
    languages.extend([(0x0409, 0x04b0), (0x0409, 0x04e4), (0, 0x04b0)]);
    for (language, encoding) in languages {
        let query = wide(OsStr::new(&format!(
            "\\StringFileInfo\\{language:04x}{encoding:04x}\\ProductVersion"
        )))?;
        if let Some(value) = queried(&data, query.as_ptr(), true) {
            let utf16 = value
                .as_chunks::<2>()
                .0
                .iter()
                .copied()
                .map(u16::from_le_bytes)
                .take_while(|unit| *unit != 0)
                .collect::<Vec<_>>();
            if let Ok(value) = String::from_utf16(&utf16) {
                let version = value.split('+').next().unwrap_or(&value);
                if package_version(version).is_some() {
                    return Ok(version.into());
                }
            }
        }
    }
    Err(invalid(
        "The update executable has no stable WindowDock product version.",
    ))
}

fn queried(data: &[u8], key: *const u16, text: bool) -> Option<&[u8]> {
    let mut address = std::ptr::null_mut();
    let mut length = 0;
    // SAFETY: data holds the version information returned by GetFileVersionInfoW,
    // the key is terminated, and the remaining parameters are writable outputs.
    if unsafe { VerQueryValueW(data.as_ptr().cast(), key, &mut address, &mut length) } == 0 {
        return None;
    }
    let offset = (address as usize).checked_sub(data.as_ptr() as usize)?;
    let length = length as usize * if text { 2 } else { 1 };
    data.get(offset..offset.checked_add(length)?)
}

fn validate_x64_pe(file: &mut std::fs::File) -> io::Result<()> {
    use std::io::{Read, Seek, SeekFrom};

    let mut dos = [0; 64];
    file.read_exact(&mut dos)?;
    let pe = u32::from_le_bytes(dos[60..64].try_into().expect("PE offset field"));
    if &dos[..2] != b"MZ" || !(64..=16 * 1024 * 1024).contains(&pe) {
        return Err(invalid("The update executable is not a Windows PE image."));
    }
    file.seek(SeekFrom::Start(u64::from(pe)))?;
    let mut header = [0; 6];
    file.read_exact(&mut header)?;
    if header != *b"PE\0\0\x64\x86" {
        return Err(invalid("The update executable is not a Windows x64 build."));
    }
    Ok(())
}

pub(crate) fn wide(text: &OsStr) -> io::Result<Vec<u16>> {
    let mut units = text.encode_wide().collect::<Vec<_>>();
    if units.contains(&0) {
        return Err(invalid("The update path contains a NUL byte."));
    }
    units.push(0);
    Ok(units)
}
