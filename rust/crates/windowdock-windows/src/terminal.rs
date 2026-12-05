use std::ffi::OsString;
use std::io::{self, ErrorKind, Read, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::ptr::null_mut;
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    DUPLICATE_SAME_ACCESS, DuplicateHandle, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{FILE_TYPE_PIPE, GetFileType};
use windows_sys::Win32::System::Console::{GetStdHandle, STD_HANDLE, STD_OUTPUT_HANDLE};
use windows_sys::Win32::System::Pipes::PeekNamedPipe;
use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, GetCurrentProcess};

use crate::native::{ProcessHandle, WindowHandle, ok, top_level, window_class, window_pid_tid};
use crate::{console, terminal_uia};

pub(crate) const MAX_HISTORY: usize = 240_000;
const MAX_WORKER_OUTPUT: u64 = 4 * MAX_HISTORY as u64 + 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalKind {
    ClassicConsole,
    WindowsTerminal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalWindow {
    pub window: WindowHandle,
    pub process_id: u32,
    pub process_start_ticks: u64,
    pub kind: TerminalKind,
    thread_id: u32,
}

impl TerminalWindow {
    pub fn identify(window: WindowHandle) -> io::Result<Self> {
        let (pid, _) = window_pid_tid(window.hwnd());
        if pid == 0 {
            return Err(unavailable());
        }
        let ticks = ProcessHandle::open(pid)?.start_ticks()?;
        Self::verify(window, pid, ticks)
    }

    pub fn verify(
        window: WindowHandle,
        process_id: u32,
        process_start_ticks: u64,
    ) -> io::Result<Self> {
        let (pid, thread_id) = window_pid_tid(window.hwnd());
        if pid == 0
            || process_id != pid
            || thread_id == 0
            || !top_level(window.hwnd())
            || process_start_ticks == 0
            || ProcessHandle::open(pid)?.start_ticks()? != process_start_ticks
        {
            return Err(unavailable());
        }
        let kind = match window_class(window.hwnd()).as_str() {
            "ConsoleWindowClass" => TerminalKind::ClassicConsole,
            "CASCADIA_HOSTING_WINDOW_CLASS" => TerminalKind::WindowsTerminal,
            _ => return Err(unavailable()),
        };
        if window_pid_tid(window.hwnd()) != (pid, thread_id) {
            return Err(unavailable());
        }
        Ok(Self {
            window,
            process_id,
            process_start_ticks,
            kind,
            thread_id,
        })
    }

    pub(crate) fn check(&self) -> io::Result<()> {
        if Self::verify(self.window, self.process_id, self.process_start_ticks)? != *self {
            return Err(unavailable());
        }
        Ok(())
    }

    fn arguments(&self) -> [OsString; 3] {
        [
            self.window.0.to_string().into(),
            self.process_id.to_string().into(),
            self.process_start_ticks.to_string().into(),
        ]
    }

    fn parse(args: &[OsString]) -> io::Result<Self> {
        let [window, pid, ticks] = args else {
            return Err(invalid_arguments());
        };
        Self::verify(WindowHandle(number(window)?), number(pid)?, number(ticks)?)
    }
}

/// Read text through a dedicated process. This call should run off the UI thread.
pub fn read_terminal_history(terminal: &TerminalWindow) -> io::Result<String> {
    terminal.check()?;
    let text = match terminal.kind {
        TerminalKind::ClassicConsole => worker_output(
            Command::new(std::env::current_exe()?)
                .arg("--console-history")
                .args(terminal.arguments()),
        ),
        TerminalKind::WindowsTerminal => terminal_worker(terminal, "history", None),
    }?;
    if text.trim().is_empty() {
        return Err(io::Error::new(
            ErrorKind::NotFound,
            "The terminal did not expose text.",
        ));
    }
    Ok(text)
}

/// List tabs in the supplied Windows Terminal window. Run away from the UI thread.
pub fn terminal_tabs(terminal: &TerminalWindow) -> io::Result<Vec<String>> {
    let result = terminal_worker(terminal, "tabs", None)?;
    serde_json::from_str(&result).map_err(|error| io::Error::new(ErrorKind::InvalidData, error))
}

/// Whether one unambiguous pane is visible in the only tab of Windows Terminal.
pub fn terminal_single_pane(terminal: &TerminalWindow) -> io::Result<bool> {
    let result = terminal_worker(terminal, "single", None)?;
    serde_json::from_str(&result).map_err(|error| io::Error::new(ErrorKind::InvalidData, error))
}

/// Focus a uniquely named Windows Terminal tab and a 1-based visible pane. Pane zero
/// selects the only visible pane. The requested terminal must already be in the foreground.
pub fn focus_terminal_pane(terminal: &TerminalWindow, tab: &str, pane: u32) -> io::Result<()> {
    validate_pane(tab, pane)?;
    terminal_worker(terminal, "focus", Some((tab, pane))).map(drop)
}

fn validate_pane(tab: &str, pane: u32) -> io::Result<()> {
    if tab.is_empty() || tab.encode_utf16().count() > 256 || tab.contains('\0') || pane > 32 {
        return Err(invalid_arguments());
    }
    Ok(())
}

fn terminal_worker(
    terminal: &TerminalWindow,
    action: &str,
    target: Option<(&str, u32)>,
) -> io::Result<String> {
    terminal.check()?;
    if terminal.kind != TerminalKind::WindowsTerminal {
        return Err(io::Error::new(
            ErrorKind::Unsupported,
            "This terminal has no Windows Terminal pane provider.",
        ));
    }
    let mut command = Command::new(std::env::current_exe()?);
    command
        .arg("--terminal-access")
        .arg(action)
        .args(terminal.arguments());
    if let Some((tab, pane)) = target {
        command.arg(tab).arg(pane.to_string());
    }
    worker_output(&mut command)
}

/// Invoke isolated terminal helper modes before initializing the desktop.
pub fn terminal_cli(args: &[OsString]) -> Option<io::Result<()>> {
    match args.first().and_then(|option| option.to_str())? {
        "--console-history" => Some((|| {
            let terminal = TerminalWindow::parse(&args[1..])?;
            let mut output = standard_pipe(STD_OUTPUT_HANDLE)?;
            output.write_all(console::history(terminal)?.as_bytes())
        })()),
        "--console-wheel-worker" => Some((|| {
            let [_, host, pid, ticks] = args else {
                return Err(invalid_arguments());
            };
            console::run_wheel_worker(WindowHandle(number(host)?), number(pid)?, number(ticks)?)
        })()),
        "--terminal-access" => Some((|| {
            let [_, action, window, pid, ticks, tail @ ..] = args else {
                return Err(invalid_arguments());
            };
            let terminal = TerminalWindow::verify(
                WindowHandle(number(window)?),
                number(pid)?,
                number(ticks)?,
            )?;
            let action = match (action.to_str(), tail) {
                (Some("tabs"), []) => terminal_uia::Action::Tabs,
                (Some("single"), []) => terminal_uia::Action::Single,
                (Some("history"), []) => terminal_uia::Action::History,
                (Some("focus"), [tab, pane]) => {
                    let tab = tab.to_str().ok_or_else(invalid_arguments)?;
                    let pane = number(pane)?;
                    validate_pane(tab, pane)?;
                    terminal_uia::Action::Focus { tab, pane }
                }
                _ => return Err(invalid_arguments()),
            };
            let mut output = standard_pipe(STD_OUTPUT_HANDLE)?;
            output.write_all(terminal_uia::execute(terminal, action)?.as_bytes())
        })()),
        _ => None,
    }
}

fn number<T: std::str::FromStr>(argument: &OsString) -> io::Result<T> {
    argument
        .to_str()
        .and_then(|value| value.parse().ok())
        .ok_or_else(invalid_arguments)
}

fn invalid_arguments() -> io::Error {
    io::Error::new(
        ErrorKind::InvalidInput,
        "Invalid terminal helper arguments.",
    )
}

pub(crate) fn unavailable() -> io::Error {
    io::Error::new(
        ErrorKind::NotFound,
        "The terminal window is no longer available.",
    )
}

pub(crate) fn standard_pipe(which: STD_HANDLE) -> io::Result<std::fs::File> {
    // SAFETY: query this process's standard handle table. No handle ownership is transferred.
    let handle = unsafe { GetStdHandle(which) };
    // SAFETY: GetFileType validates the opaque standard handle without changing it.
    let pipe = !handle.is_null()
        && handle != INVALID_HANDLE_VALUE
        && unsafe { GetFileType(handle) } == FILE_TYPE_PIPE;
    if !pipe {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "The terminal worker requires a redirected pipe.",
        ));
    }
    let mut pipe = null_mut();
    // SAFETY: duplicate into this process. The output pointer is writable, and the duplicate
    // is independent of the standard handle table when the worker attaches to a console.
    unsafe {
        let process = GetCurrentProcess();
        ok(DuplicateHandle(
            process,
            handle,
            process,
            &mut pipe,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        ))?;
        Ok(std::fs::File::from_raw_handle(pipe))
    }
}

fn worker_output(command: &mut Command) -> io::Result<String> {
    let mut worker = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()?;
    let mut stdout = worker
        .stdout
        .take()
        .expect("terminal worker output is piped");
    let mut bytes = Vec::new();
    let mut stderr = worker
        .stderr
        .take()
        .expect("terminal worker errors are piped");
    let mut diagnostic = Vec::new();
    let deadline = Instant::now() + Duration::from_millis(4500);
    let result = (|| {
        loop {
            let status = worker.try_wait()?;
            let output_read = read_available(&mut stdout, &mut bytes, MAX_WORKER_OUTPUT)?;
            let diagnostic_read = read_available(&mut stderr, &mut diagnostic, 8_192)?;
            if output_read || diagnostic_read {
                continue;
            }
            if let Some(status) = status {
                return if status.success() {
                    String::from_utf8(bytes)
                        .map_err(|error| io::Error::new(ErrorKind::InvalidData, error))
                } else {
                    Err(io::Error::other(format!(
                        "The terminal worker could not complete its action ({status}). {}",
                        String::from_utf8_lossy(&diagnostic).trim()
                    )))
                };
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    ErrorKind::TimedOut,
                    "The terminal worker timed out.",
                ));
            }
            thread::sleep(Duration::from_millis(10));
        }
    })();
    if result.is_err() {
        let _ = worker.kill();
        let _ = worker.wait();
    }
    result
}

fn read_available(
    pipe: &mut (impl AsRawHandle + Read),
    bytes: &mut Vec<u8>,
    limit: u64,
) -> io::Result<bool> {
    let mut count = 0;
    // SAFETY: the worker's redirected stream owns a pipe handle, and only the byte count is requested.
    let success = unsafe {
        PeekNamedPipe(
            pipe.as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            &mut count,
            null_mut(),
        )
    };
    if success == 0 || count == 0 {
        return Ok(false);
    }
    if bytes.len() as u64 + u64::from(count) > limit {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "The terminal worker output was too large.",
        ));
    }
    let offset = bytes.len();
    bytes.resize(offset + count as usize, 0);
    pipe.read_exact(&mut bytes[offset..])?;
    Ok(true)
}
