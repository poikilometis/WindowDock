use std::collections::HashMap;
use std::fs::File;
use std::io::{self, ErrorKind, Read, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE, POINT, RECT,
};
use windows_sys::Win32::Graphics::Gdi::{PtInRect, ScreenToClient};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::Console::*;
use windows_sys::Win32::System::Pipes::PeekNamedPipe;
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{IsWindowEnabled, VK_PACKET};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::catalog::claim;
use crate::native::{
    ProcessHandle, WindowHandle, ok, owner, top_level, window_class, window_pid_tid,
};
use crate::terminal::{MAX_HISTORY, TerminalKind, TerminalWindow, standard_pipe, unavailable};

const MAX_SCROLL_SESSIONS: usize = 128;
const MAX_SCROLL_LATENCY: Duration = Duration::from_millis(650);
const WHEEL_FRAME: usize = 40;

pub(crate) struct ConsoleWheel {
    sender: SyncSender<QueuedWheelEvent>,
    stopped: Arc<AtomicBool>,
}

impl ConsoleWheel {
    pub(crate) fn start(host: WindowHandle) -> io::Result<Self> {
        let process = std::process::id();
        let ticks = ProcessHandle::open(process)?.start_ticks()?;
        let program = std::env::current_exe()?;
        let (sender, receiver) = mpsc::sync_channel(64);
        let stopped = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&stopped);
        thread::Builder::new()
            .name("WindowDock console wheel dispatcher".into())
            .spawn(move || dispatch(receiver, &program, host, process, ticks, &stop))?;
        Ok(Self { sender, stopped })
    }

    pub(crate) fn send(
        &self,
        window: WindowHandle,
        host: WindowHandle,
        claim: usize,
        message: u32,
        point: POINT,
        delta: i16,
    ) -> bool {
        self.sender
            .try_send(QueuedWheelEvent {
                expires: Instant::now() + MAX_SCROLL_LATENCY,
                event: WheelEvent {
                    window,
                    host,
                    claim,
                    message,
                    point,
                    delta,
                },
            })
            .is_ok()
    }

    pub(crate) fn stop(&self) {
        // Disabling hover must not replay wheel events queued for an earlier layout.
        self.stopped.store(true, Ordering::Relaxed);
    }
}

impl Drop for ConsoleWheel {
    fn drop(&mut self) {
        self.stop();
    }
}

struct QueuedWheelEvent {
    expires: Instant,
    event: WheelEvent,
}

#[derive(Clone, Copy)]
struct WheelEvent {
    window: WindowHandle,
    host: WindowHandle,
    claim: usize,
    message: u32,
    point: POINT,
    delta: i16,
}

impl WheelEvent {
    fn encode(self) -> [u8; WHEEL_FRAME] {
        let mut bytes = [0; WHEEL_FRAME];
        bytes[..8].copy_from_slice(&(self.window.0 as i64).to_le_bytes());
        bytes[8..16].copy_from_slice(&(self.host.0 as i64).to_le_bytes());
        bytes[16..24].copy_from_slice(&(self.claim as u64).to_le_bytes());
        bytes[24..28].copy_from_slice(&self.message.to_le_bytes());
        bytes[28..32].copy_from_slice(&self.point.x.to_le_bytes());
        bytes[32..36].copy_from_slice(&self.point.y.to_le_bytes());
        bytes[36..38].copy_from_slice(&self.delta.to_le_bytes());
        bytes
    }

    fn decode(bytes: [u8; WHEEL_FRAME]) -> Option<Self> {
        let message = u32::from_le_bytes(bytes[24..28].try_into().ok()?);
        let delta = i16::from_le_bytes(bytes[36..38].try_into().ok()?);
        if !matches!(message, WM_MOUSEWHEEL | WM_MOUSEHWHEEL) || delta == 0 || bytes[38..] != [0, 0]
        {
            return None;
        }
        Some(Self {
            window: WindowHandle(
                i64::from_le_bytes(bytes[..8].try_into().ok()?)
                    .try_into()
                    .ok()?,
            ),
            host: WindowHandle(
                i64::from_le_bytes(bytes[8..16].try_into().ok()?)
                    .try_into()
                    .ok()?,
            ),
            claim: u64::from_le_bytes(bytes[16..24].try_into().ok()?)
                .try_into()
                .ok()?,
            message,
            point: POINT {
                x: i32::from_le_bytes(bytes[28..32].try_into().ok()?),
                y: i32::from_le_bytes(bytes[32..36].try_into().ok()?),
            },
            delta,
        })
    }

    fn is_docked(self, host_pid: u32) -> bool {
        let window = self.window.hwnd();
        if self.claim == 0
            || self.host.0 == 0
            || window_pid_tid(self.host.hwnd()).0 != host_pid
            || owner(window) != self.host.hwnd()
            || claim(window) != self.claim
            || window_class(window) != "ConsoleWindowClass"
        {
            return false;
        }
        // SAFETY: query only the claimed console and its current hit-test status. A menu or
        // application above the pane makes the queued wheel event ineligible.
        unsafe {
            IsWindowVisible(window) != 0
                && IsWindowEnabled(window) != 0
                && GetForegroundWindow() != window
                && GetAncestor(WindowFromPoint(self.point), GA_ROOT) == window
        }
    }

    fn post_wheel(self, host_pid: u32) {
        if !self.is_docked(host_pid) {
            return;
        }
        let delta = usize::from(self.delta as u16) << 16;
        let point = ((self.point.y as u16 as u32) << 16) | u32::from(self.point.x as u16);
        // SAFETY: the target has just passed the exact claim and hit-test checks. This system
        // wheel message is asynchronous and does not change window focus.
        unsafe { PostMessageW(self.window.hwnd(), self.message, delta, point as isize) };
    }
}

fn dispatch(
    events: Receiver<QueuedWheelEvent>,
    program: &Path,
    host: WindowHandle,
    pid: u32,
    ticks: u64,
    stopped: &AtomicBool,
) {
    let mut worker = None;
    let mut retry_at = Instant::now();
    for QueuedWheelEvent { expires, event } in events {
        if stopped.load(Ordering::Relaxed) {
            return;
        }
        if Instant::now() >= expires || !event.is_docked(pid) {
            continue;
        }
        if worker.is_none() && Instant::now() >= retry_at {
            match WheelWorker::start(program, host, pid, ticks) {
                Ok(started) => worker = Some(started),
                Err(_) => retry_at = Instant::now() + Duration::from_secs(1),
            }
        }
        if stopped.load(Ordering::Relaxed) {
            return;
        }
        if Instant::now() >= expires {
            continue;
        }
        if let Some(active) = &mut worker {
            // A timeout after sending the frame is ambiguous. Avoid injecting that wheel
            // event a second time when the worker might already have delivered it.
            if active.deliver(event, expires).is_err() {
                worker = None;
                retry_at = Instant::now() + Duration::from_secs(1);
            }
        } else {
            event.post_wheel(pid);
        }
    }
}

struct WheelWorker {
    process: Child,
    input: ChildStdin,
    acknowledgment: ChildStdout,
}

impl WheelWorker {
    fn start(program: &Path, host: WindowHandle, pid: u32, ticks: u64) -> io::Result<Self> {
        let mut process = Command::new(program)
            .arg("--console-wheel-worker")
            .args([host.0.to_string(), pid.to_string(), ticks.to_string()])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()?;
        let input = process.stdin.take().expect("console worker input is piped");
        let acknowledgment = process
            .stdout
            .take()
            .expect("console worker acknowledgment is piped");
        Ok(Self {
            process,
            input,
            acknowledgment,
        })
    }

    fn deliver(&mut self, event: WheelEvent, deadline: Instant) -> io::Result<()> {
        self.input.write_all(&event.encode())?;
        while Instant::now() < deadline {
            let mut available = 0;
            // SAFETY: only the byte count in the worker's bounded acknowledgment pipe is queried.
            ok(unsafe {
                PeekNamedPipe(
                    self.acknowledgment.as_raw_handle(),
                    null_mut(),
                    0,
                    null_mut(),
                    &mut available,
                    null_mut(),
                )
            })?;
            if available > 0 {
                return self.acknowledgment.read_exact(&mut [0]);
            }
            thread::sleep(Duration::from_millis(5));
        }
        Err(io::Error::new(
            ErrorKind::TimedOut,
            "The console wheel worker stopped responding.",
        ))
    }
}

impl Drop for WheelWorker {
    fn drop(&mut self) {
        // This is the exact background helper created by this dispatcher.
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

pub(crate) fn run_wheel_worker(host: WindowHandle, pid: u32, ticks: u64) -> io::Result<()> {
    if pid == 0
        || ticks == 0
        || !top_level(host.hwnd())
        || window_pid_tid(host.hwnd()).0 != pid
        || ProcessHandle::open(pid)?.start_ticks()? != ticks
    {
        return Err(unavailable());
    }
    let mut input = standard_pipe(STD_INPUT_HANDLE)?;
    let mut acknowledgment = standard_pipe(STD_OUTPUT_HANDLE)?;
    let mut bytes = [0; WHEEL_FRAME];
    let mut remainders = HashMap::new();
    loop {
        match input.read_exact(&mut bytes) {
            Ok(()) => (),
            Err(error) if error.kind() == ErrorKind::UnexpectedEof => return Ok(()),
            Err(error) => return Err(error),
        }
        if let Some(event) = WheelEvent::decode(bytes)
            && event.is_docked(pid)
            && !send_mouse_input(event, pid, &mut remainders).unwrap_or_default()
        {
            event.post_wheel(pid);
        }
        acknowledgment.write_all(&[1])?;
    }
}

fn send_mouse_input(
    event: WheelEvent,
    host_pid: u32,
    remainders: &mut HashMap<(usize, u32), i32>,
) -> io::Result<bool> {
    let terminal = TerminalWindow::identify(event.window)?;
    let mut position = event.point;
    let mut client = RECT::default();
    // SAFETY: the window and both writable coordinate buffers have valid Win32 layouts.
    let point_in_client = unsafe {
        ScreenToClient(event.window.hwnd(), &mut position) != 0
            && GetClientRect(event.window.hwnd(), &mut client) != 0
            && PtInRect(&client, position) != 0
    };
    if !point_in_client {
        return Ok(false);
    }
    let _attachment = Attached::to_classic(terminal)?;
    let input = console_device(windows_sys::w!("CONIN$"), GENERIC_READ | GENERIC_WRITE)?;
    let output = console_device(windows_sys::w!("CONOUT$"), GENERIC_READ)?;
    let mut mode = 0;
    // SAFETY: `input` is a validated console handle and `mode` is a writable scalar output.
    ok(unsafe { GetConsoleMode(input.as_raw_handle(), &mut mode) })?;
    if mode & (ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT | ENABLE_QUICK_EDIT_MODE) != 0 {
        return Ok(false);
    }
    let screen = screen_buffer(&output)?;
    let columns = i32::from(screen.srWindow.Right) - i32::from(screen.srWindow.Left) + 1;
    let rows = i32::from(screen.srWindow.Bottom) - i32::from(screen.srWindow.Top) + 1;
    if columns <= 0 || rows <= 0 || i32::from(screen.dwSize.Y) > rows || !event.is_docked(host_pid)
    {
        return Ok(false);
    }
    let column = (i64::from(position.x) * i64::from(columns) / i64::from(client.right)) as i32;
    let row = (i64::from(position.y) * i64::from(rows) / i64::from(client.bottom)) as i32;

    let records = if mode & ENABLE_VIRTUAL_TERMINAL_INPUT != 0 {
        if !has_raw_vt_agent() {
            return Ok(false);
        }
        vt_records(event, column, row, remainders)
    } else if mode & ENABLE_MOUSE_INPUT != 0 {
        vec![INPUT_RECORD {
            EventType: MOUSE_EVENT as u16,
            Event: INPUT_RECORD_0 {
                MouseEvent: MOUSE_EVENT_RECORD {
                    dwMousePosition: COORD {
                        X: (i32::from(screen.srWindow.Left) + column) as i16,
                        Y: (i32::from(screen.srWindow.Top) + row) as i16,
                    },
                    dwButtonState: u32::from(event.delta as u16) << 16,
                    dwControlKeyState: 0,
                    dwEventFlags: if event.message == WM_MOUSEHWHEEL {
                        MOUSE_HWHEELED
                    } else {
                        MOUSE_WHEELED
                    },
                },
            },
        }]
    } else {
        return Ok(false);
    };
    if records.is_empty() {
        return Ok(true);
    }
    if !event.is_docked(host_pid) {
        return Ok(false);
    }
    let mut written = 0;
    // SAFETY: hold the console attachment and exact pane claim through the write. The system
    // receives a live buffer containing only mouse records or bounded terminal wheel encoding.
    ok(unsafe {
        WriteConsoleInputW(
            input.as_raw_handle(),
            records.as_ptr(),
            records.len() as u32,
            &mut written,
        )
    })?;
    Ok(written != 0)
}

fn has_raw_vt_agent() -> bool {
    let mut pids = [0; 32];
    // SAFETY: the currently attached worker supplies a writable array of the specified length.
    let count = unsafe { GetConsoleProcessList(pids.as_mut_ptr(), pids.len() as u32) } as usize;
    count <= pids.len()
        && pids[..count].iter().any(|&pid| {
            ProcessHandle::open(pid)
                .and_then(|process| process.executable_path())
                .is_ok_and(|path| {
                    Path::new(&path)
                        .file_stem()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| {
                            name.eq_ignore_ascii_case("claude")
                                || name.eq_ignore_ascii_case("codex")
                        })
                })
        })
}

fn vt_records(
    event: WheelEvent,
    column: i32,
    row: i32,
    remainders: &mut HashMap<(usize, u32), i32>,
) -> Vec<INPUT_RECORD> {
    let key = (event.claim, event.message);
    if remainders.len() >= MAX_SCROLL_SESSIONS && !remainders.contains_key(&key) {
        remainders.clear();
    }
    let remainder = remainders.entry(key).or_default();
    let delta = *remainder + i32::from(event.delta);
    let notches = delta / WHEEL_DELTA as i32;
    *remainder = delta % WHEEL_DELTA as i32;
    let button = match (event.message, notches > 0) {
        (WM_MOUSEWHEEL, true) => 64,
        (WM_MOUSEWHEEL, false) => 65,
        (_, true) => 67,
        (_, false) => 66,
    };
    let sequence = format!("\u{1b}[<{button};{};{}M", column + 1, row + 1);
    (0..notches.unsigned_abs())
        .flat_map(|_| {
            sequence.encode_utf16().map(|character| INPUT_RECORD {
                EventType: KEY_EVENT as u16,
                Event: INPUT_RECORD_0 {
                    KeyEvent: KEY_EVENT_RECORD {
                        bKeyDown: 1,
                        wRepeatCount: 1,
                        wVirtualKeyCode: VK_PACKET,
                        uChar: KEY_EVENT_RECORD_0 {
                            UnicodeChar: character,
                        },
                        ..Default::default()
                    },
                },
            })
        })
        .collect()
}

pub(crate) fn history(terminal: TerminalWindow) -> io::Result<String> {
    let _attachment = Attached::to_classic(terminal)?;
    let output = console_device(windows_sys::w!("CONOUT$"), GENERIC_READ)?;
    let screen = screen_buffer(&output)?;
    let width = usize::try_from(screen.dwSize.X).unwrap_or(0);
    let height = screen.dwSize.Y;
    if width == 0 || height <= 0 {
        return Err(unavailable());
    }
    let last = screen
        .dwCursorPosition
        .Y
        .max(screen.srWindow.Bottom)
        .clamp(0, height - 1);
    let count = (MAX_HISTORY / (width + 1)).clamp(1, 4000) as i16;
    let mut line = vec![0_u16; width];
    let mut text = String::new();
    for row in last.saturating_sub(count - 1).max(0)..=last {
        let mut read = 0;
        // SAFETY: the writable UTF-16 line buffer covers its advertised width and this row
        // is within the attached buffer. Reading text does not consume any console input.
        ok(unsafe {
            ReadConsoleOutputCharacterW(
                output.as_raw_handle(),
                line.as_mut_ptr(),
                width as u32,
                COORD { X: 0, Y: row },
                &mut read,
            )
        })?;
        let line = String::from_utf16_lossy(&line[..read as usize]);
        text.push_str(line.trim_end_matches([' ', '\0']));
        text.push('\n');
    }
    text.truncate(text.trim_end_matches('\n').len());
    Ok(text)
}

struct Attached;

impl Attached {
    fn to_classic(terminal: TerminalWindow) -> io::Result<Self> {
        terminal.check()?;
        if terminal.kind != TerminalKind::ClassicConsole {
            return Err(unavailable());
        }
        // SAFETY: only a dedicated helper reaches these calls, after duplicating its pipes.
        // Rust or a launcher can give a worker an inherited hidden console. Detach from
        // that association first and then attach this process only to the verified console.
        unsafe {
            FreeConsole();
            ok(AttachConsole(terminal.process_id))?;
        }
        let attachment = Self;
        // SAFETY: the attributed console is queried without affecting its clients.
        if unsafe { GetConsoleWindow() } != terminal.window.hwnd() {
            return Err(unavailable());
        }
        // SAFETY: ignore Ctrl+C in this helper only while briefly sharing the console.
        unsafe { SetConsoleCtrlHandler(None, 1) };
        Ok(attachment)
    }
}

impl Drop for Attached {
    fn drop(&mut self) {
        // SAFETY: detach only the isolated worker process, leaving the original console alive.
        unsafe { FreeConsole() };
    }
}

fn console_device(name: *const u16, access: u32) -> io::Result<File> {
    // SAFETY: `name` is a static UTF-16 console device name, null terminated.
    let handle = unsafe {
        CreateFileW(
            name,
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            null(),
            OPEN_EXISTING,
            0,
            null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: CreateFile returned this newly owned kernel handle.
    Ok(unsafe { File::from_raw_handle(handle) })
}

fn screen_buffer(output: &File) -> io::Result<CONSOLE_SCREEN_BUFFER_INFO> {
    let mut screen = CONSOLE_SCREEN_BUFFER_INFO::default();
    // SAFETY: `output` is an open console screen buffer, and `screen` is writable.
    ok(unsafe { GetConsoleScreenBufferInfo(output.as_raw_handle(), &mut screen) })?;
    Ok(screen)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reused_window_handle_does_not_inherit_vt_scroll_remainders() {
        let mut remainders = HashMap::new();
        let event = WheelEvent {
            window: WindowHandle(1),
            host: WindowHandle(2),
            claim: 3,
            message: WM_MOUSEWHEEL,
            point: POINT::default(),
            delta: WHEEL_DELTA as i16 / 2,
        };
        assert!(vt_records(event, 0, 0, &mut remainders).is_empty());
        let reclaimed = WheelEvent { claim: 4, ..event };
        assert!(vt_records(reclaimed, 0, 0, &mut remainders).is_empty());
        assert!(!vt_records(reclaimed, 0, 0, &mut remainders).is_empty());
    }
}
