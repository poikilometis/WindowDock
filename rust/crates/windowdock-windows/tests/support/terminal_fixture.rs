use std::{
    env, io,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    ptr::null_mut,
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use windowdock_windows::{
    DockHost, Placement, Rect, TerminalKind, TerminalWindow, WindowCandidate, WindowHandle,
    candidate_for, enumerate_windows, focus_terminal_pane, foreground_window, monitors,
    read_terminal_history, terminal_single_pane, terminal_tabs,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetWindowThreadProcessId, PostMessageW, SW_SHOWNOACTIVATE, SetForegroundWindow, ShowWindow,
    WM_CLOSE,
};

const STARTUP: Duration = Duration::from_secs(12);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
const MULTI_TAB: &str = "Fixture split tab";
const OTHER_TAB: &str = "Fixture second tab";
const DUPLICATE: &str = "Fixture duplicate tab";
const SINGLE_TEXT: &str = "WindowDock terminal single pane résumé 窗口";
const LEFT_TEXT: &str = "WindowDock terminal split left";
const RIGHT_TEXT: &str = "WindowDock terminal split right";

pub fn run(executable: &Path) -> io::Result<()> {
    let executable = executable.canonicalize()?;
    let root = executable.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "Portable terminal folder is missing.",
        )
    })?;
    if !root.join(".portable").is_file()
        || !executable
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("WindowsTerminal.exe"))
        || enumerate_windows(true)?
            .iter()
            .any(|window| matches_executable(window, &executable))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Use a stopped, isolated portable Windows Terminal copy with its .portable marker.",
        ));
    }

    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let unique_title = format!("WindowDock UI Automation fixture {}", std::process::id());
    let terminal_name = format!("WindowDock-fixture-{unique}");
    let mut launch = Command::new(&executable);
    launch
        .current_dir(root)
        .arg("--window")
        .arg(&terminal_name)
        .args([
            "new-tab",
            "--title",
            &unique_title,
            "--suppressApplicationTitle",
        ]);
    configure_pane(&mut launch, SINGLE_TEXT)?;
    let fixture = Opened::launch(launch, executable, terminal_name, &unique_title)?;
    let terminal = TerminalWindow::identify(fixture.handle)?;
    assert_eq!(terminal.kind, TerminalKind::WindowsTerminal);
    assert!(wait_for(
        || terminal_tabs(&terminal).is_ok_and(|tabs| tabs == [unique_title.clone()])
    ));
    assert!(terminal_single_pane(&terminal)?);
    let mut history = String::new();
    assert!(
        wait_for(|| {
            history = read_terminal_history(&terminal).unwrap_or_default();
            history.contains(SINGLE_TEXT)
        }),
        "single pane fixture did not print its marker: {:?}",
        history.chars().take(300).collect::<String>()
    );

    fixture.run(
        &[
            "new-tab",
            "--title",
            MULTI_TAB,
            "--suppressApplicationTitle",
        ],
        LEFT_TEXT,
    )?;
    fixture.run(
        &[
            "split-pane",
            "--vertical",
            "--title",
            MULTI_TAB,
            "--suppressApplicationTitle",
        ],
        RIGHT_TEXT,
    )?;
    fixture.run(
        &[
            "new-tab",
            "--title",
            OTHER_TAB,
            "--suppressApplicationTitle",
        ],
        SINGLE_TEXT,
    )?;
    fixture.run(
        &[
            "new-tab",
            "--title",
            DUPLICATE,
            "--suppressApplicationTitle",
        ],
        SINGLE_TEXT,
    )?;
    fixture.run(
        &[
            "new-tab",
            "--title",
            DUPLICATE,
            "--suppressApplicationTitle",
        ],
        SINGLE_TEXT,
    )?;
    assert!(wait_for(|| terminal_tabs(&terminal).is_ok_and(|tabs| {
        tabs.iter().any(|tab| tab == MULTI_TAB)
            && tabs.iter().any(|tab| tab == OTHER_TAB)
            && tabs.iter().filter(|tab| tab.as_str() == DUPLICATE).count() == 2
    })));
    assert!(!terminal_single_pane(&terminal)?);
    fixture.activate()?;
    assert!(focus_terminal_pane(&terminal, DUPLICATE, 0).is_err());
    assert!(focus_terminal_pane(&terminal, MULTI_TAB, 0).is_err());
    focus_terminal_pane(&terminal, MULTI_TAB, 1)?;
    assert!(read_terminal_history(&terminal)?.contains(LEFT_TEXT));
    focus_terminal_pane(&terminal, MULTI_TAB, 2)?;
    assert!(read_terminal_history(&terminal)?.contains(RIGHT_TEXT));
    focus_terminal_pane(&terminal, OTHER_TAB, 0)?;
    assert!(read_terminal_history(&terminal)?.contains(SINGLE_TEXT));
    println!(
        "PASS Windows Terminal tab listing, ambiguity rejection, left/right focus and exact focused history"
    );
    check_docking(&terminal)?;
    Ok(())
}

fn configure_pane(command: &mut Command, message: &str) -> io::Result<()> {
    command
        .arg(env::current_exe()?)
        .args(["--terminal-fixture-pane", message])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(())
}

pub fn pane(marker: &std::ffi::OsStr) -> io::Result<()> {
    let marker = marker
        .to_str()
        .filter(|marker| [SINGLE_TEXT, LEFT_TEXT, RIGHT_TEXT].contains(marker))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Unknown fixture marker."))?;
    println!("{marker}");
    thread::sleep(Duration::from_secs(75));
    Ok(())
}

struct Opened {
    process: Child,
    executable: PathBuf,
    handle: WindowHandle,
    terminal_name: String,
}

impl Opened {
    fn launch(
        mut command: Command,
        executable: PathBuf,
        terminal_name: String,
        title: &str,
    ) -> io::Result<Self> {
        let mut fixture = Self {
            process: command.spawn()?,
            executable,
            handle: WindowHandle(0),
            terminal_name,
        };
        if !wait_for(|| {
            if let Some(window) = enumerate_windows(false).ok().and_then(|windows| {
                windows.into_iter().find(|window| {
                    window.title == title && matches_executable(window, &fixture.executable)
                })
            }) {
                fixture.handle = window.handle;
            }
            fixture.handle.0 != 0
        }) {
            return Err(io::Error::other(format!(
                "Portable Windows Terminal startup failed: {:?}",
                fixture.process.try_wait()?
            )));
        }
        Ok(fixture)
    }

    fn run(&self, arguments: &[&str], message: &str) -> io::Result<()> {
        let mut command = Command::new(&self.executable);
        command
            .arg("--window")
            .arg(&self.terminal_name)
            .args(arguments);
        configure_pane(&mut command, message)?;
        let mut child = command.spawn()?;
        if !wait_for(|| child.try_wait().is_ok_and(|exit| exit.is_some())) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "The fixture Terminal command did not finish.",
            ));
        }
        if !child.wait()?.success() {
            return Err(io::Error::other(
                "The fixture Terminal rejected the command.",
            ));
        }
        Ok(())
    }

    fn activate(&self) -> io::Result<()> {
        TerminalWindow::identify(self.handle)?;
        // SAFETY: this is the exact HWND of the separately launched portable fixture.
        unsafe { SetForegroundWindow(self.handle.0 as _) };
        if !wait_for(|| foreground_window() == Some(self.handle)) {
            return Err(io::Error::other(
                "Windows kept the portable fixture in the background.",
            ));
        }
        Ok(())
    }
}

impl Drop for Opened {
    fn drop(&mut self) {
        if self.handle.0 != 0 {
            let mut pid = 0;
            // SAFETY: Verify the fixture HWND belongs to the portable child before closing it.
            unsafe {
                GetWindowThreadProcessId(self.handle.0 as _, &mut pid);
                if pid == self.process.id() {
                    PostMessageW(self.handle.0 as _, WM_CLOSE, 0, 0);
                }
            }
        }
        if !wait_until(CLOSE_TIMEOUT, || {
            self.process.try_wait().is_ok_and(|exit| exit.is_some())
        }) {
            let _ = self.process.kill();
            let _ = self.process.wait();
        }
    }
}

fn matches_executable(window: &WindowCandidate, executable: &Path) -> bool {
    window.class_name == "CASCADIA_HOSTING_WINDOW_CLASS"
        && Path::new(&window.executable_path)
            .canonicalize()
            .is_ok_and(|path| path == executable)
}

fn wait_for(condition: impl FnMut() -> bool) -> bool {
    wait_until(STARTUP, condition)
}

fn wait_until(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if condition() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(30));
    }
}

fn check_docking(terminal: &TerminalWindow) -> io::Result<()> {
    let handle = terminal.window;
    let candidate = candidate_for(handle, false)
        .ok_or_else(|| io::Error::other("The fixture window is unavailable."))?;
    let saved_owner = super::owner(handle);
    let saved_rect = super::rect(handle.0 as _);
    let saved_styles = super::styles(handle);
    let primary = monitors()?
        .into_iter()
        .find(|monitor| monitor.primary)
        .ok_or_else(|| io::Error::other("The Windows desktop reported no primary monitor."))?;
    let area = primary.work_area;
    let bounds = Rect {
        x: area.x + 24,
        y: area.y + 52,
        width: (area.width - 48).min(1_120),
        height: (area.height - 76).min(720),
    };
    let host = super::window(
        "WindowDock Terminal fixture host",
        bounds.x - 12,
        bounds.y - 36,
        bounds.width + 24,
        bounds.height + 48,
        null_mut(),
    );
    // SAFETY: this fixture owns its separate native host and shows it without activation.
    unsafe { ShowWindow(host.0, SW_SHOWNOACTIVATE) };
    let mut dock = DockHost::new(WindowHandle(host.0 as _))?;
    dock.attach(&candidate)?;
    assert_eq!(super::owner(handle), WindowHandle(host.0 as _));
    dock.synchronize(
        true,
        &[Placement {
            window: handle,
            bounds,
            clip: None,
        }],
    )?;
    assert!(
        dock.activate(handle)?,
        "Windows refused to activate the docked fixture Terminal"
    );
    focus_terminal_pane(terminal, MULTI_TAB, 2)?;
    assert!(read_terminal_history(terminal)?.contains(RIGHT_TEXT));
    focus_terminal_pane(terminal, MULTI_TAB, 1)?;
    assert!(read_terminal_history(terminal)?.contains(LEFT_TEXT));
    assert!(dock.release(handle)?);
    assert_eq!(super::owner(handle), saved_owner);
    assert_eq!(super::rect(handle.0 as _), saved_rect);
    assert_eq!(super::styles(handle), saved_styles);
    println!("PASS docked Windows Terminal pane focus and native geometry/style restoration");
    Ok(())
}
