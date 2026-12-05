use std::{
    env, fs,
    os::windows::process::CommandExt as _,
    path::PathBuf,
    process::{Child, Command},
    ptr::{null, null_mut},
    thread,
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM},
        System::Threading::CREATE_NO_WINDOW,
        UI::WindowsAndMessaging::{
            EnumChildWindows, FindWindowExW, GetClassNameW, GetSystemMetrics,
            GetWindowThreadProcessId, SM_CXSCREEN, SM_CYSCREEN, SMTO_ABORTIFHUNG,
            SendMessageTimeoutW, SetCursorPos, WM_GETTEXT,
        },
    },
    core::{BOOL, w},
};

use super::super::{bounds, wait_for};

pub(super) struct Reader {
    process: Child,
    text: HWND,
    report: PathBuf,
    announcements: Vec<Value>,
}

impl Reader {
    pub(super) fn start() -> Self {
        assert_eq!(env::var("GITHUB_ACTIONS").as_deref(), Ok("true"));
        assert_eq!(
            env::var("RUNNER_ENVIRONMENT").as_deref(),
            Ok("github-hosted")
        );
        assert_eq!(env::var("RUNNER_OS").as_deref(), Ok("Windows"));
        let exe =
            env::var_os("WINDOWDOCK_NVDA_FIXTURE_EXE").expect("run the pinned NVDA bootstrap");
        let config = PathBuf::from(
            env::var_os("WINDOWDOCK_NVDA_FIXTURE_CONFIG").expect("use a disposable NVDA profile"),
        );
        let report = PathBuf::from(
            env::var_os("WINDOWDOCK_NVDA_FIXTURE_REPORT").expect("set the NVDA report path"),
        );
        let process = Command::new(exe)
            .creation_flags(CREATE_NO_WINDOW)
            .args(["--disable-addons", "--no-sr-flag", "--config-path"])
            .arg(&config)
            .arg("--log-file")
            .arg(config.join("nvda.log"))
            .spawn()
            .expect("start the verified portable NVDA copy");
        let mut reader = Self {
            process,
            text: null_mut(),
            report,
            announcements: Vec::new(),
        };
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            if let Some((viewer, text)) = speech_viewer(reader.process.id()) {
                reader.text = text;
                leave_pointer_outside(viewer);
                return reader;
            }
            if let Some(status) = reader.process.try_wait().unwrap() {
                panic!("Portable NVDA exited before Speech Viewer appeared: {status}");
            }
            thread::sleep(Duration::from_millis(100));
        }
        panic!("NVDA Speech Viewer did not expose its text control");
    }

    pub(super) fn transcript(&self) -> String {
        let mut text = vec![0_u16; 16_384];
        let mut copied = 0;
        // SAFETY: this system message copies bounded text from the verified NVDA control into
        // caller-owned storage. Unlike GetWindowTextW, WM_GETTEXT can read another process's edit.
        let sent = unsafe {
            SendMessageTimeoutW(
                self.text,
                WM_GETTEXT,
                text.len(),
                text.as_mut_ptr() as LPARAM,
                SMTO_ABORTIFHUNG,
                300,
                &mut copied,
            )
        };
        assert_ne!(sent, 0, "could not read NVDA Speech Viewer");
        assert!(
            copied < text.len() - 1,
            "NVDA Speech Viewer exceeded its fixture buffer"
        );
        String::from_utf16_lossy(&text[..copied])
    }

    pub(super) fn expect_announcement(&mut self, before: &str, name: &str) {
        let expected = words(name);
        let mut announced = String::new();
        assert!(
            wait_for(|| {
                let current = self.transcript();
                let Some(tail) = current.strip_prefix(before) else {
                    return false;
                };
                if let Some(line) = tail.lines().find(|line| words(line).contains(&expected)) {
                    announced = line.to_owned();
                }
                !announced.is_empty()
            }),
            "NVDA did not announce {name} after its focus changed"
        );
        println!("NVDA Speech Viewer: {announced}");
        self.announcements
            .push(json!({ "control": name, "speech": announced }));
        let report = json!({
            "reader": "NVDA 2026.3.2",
            "source": "Speech Viewer",
            "announcements": self.announcements,
        });
        fs::write(&self.report, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

fn speech_viewer(pid: u32) -> Option<(HWND, HWND)> {
    let mut previous = null_mut();
    loop {
        // SAFETY: the caption is NUL-terminated, and the previous handle came from this search.
        let viewer =
            unsafe { FindWindowExW(null_mut(), previous, null(), w!("NVDA Speech Viewer")) };
        if viewer.is_null() {
            return None;
        }
        previous = viewer;
        let mut owner = 0;
        // SAFETY: the output PID is writable and the window was found by FindWindowExW.
        unsafe { GetWindowThreadProcessId(viewer, &mut owner) };
        if owner == pid {
            let mut text: HWND = null_mut();
            // SAFETY: enumeration is synchronous and the callback only writes this result slot.
            unsafe { EnumChildWindows(viewer, Some(find_rich_edit), &raw mut text as LPARAM) };
            if !text.is_null() {
                return Some((viewer, text));
            }
        }
    }
}

unsafe extern "system" fn find_rich_edit(child: HWND, found: LPARAM) -> BOOL {
    let mut class = [0_u16; 64];
    // SAFETY: this HWND belongs to the viewer's child tree and the output buffer is writable.
    let length = unsafe { GetClassNameW(child, class.as_mut_ptr(), class.len() as i32) };
    if length <= 0
        || !String::from_utf16_lossy(&class[..length as usize])
            .to_ascii_lowercase()
            .starts_with("richedit")
    {
        return 1;
    }
    // SAFETY: our synchronous EnumChildWindows call passed a live writable HWND slot.
    unsafe { *(found as *mut HWND) = child };
    0
}

fn leave_pointer_outside(viewer: HWND) {
    let viewer = bounds(viewer);
    // SAFETY: reading primary display metrics is independent of window focus.
    let (right, bottom) = unsafe {
        (
            GetSystemMetrics(SM_CXSCREEN) - 1,
            GetSystemMetrics(SM_CYSCREEN) - 1,
        )
    };
    let (x, y) = [(0, 0), (right, 0), (0, bottom), (right, bottom)]
        .into_iter()
        .find(|&(x, y)| {
            x < viewer.left || x >= viewer.right || y < viewer.top || y >= viewer.bottom
        })
        .expect("the Speech Viewer must leave part of the CI desktop free");
    // The viewer pauses updates while the pointer is over its edit. This fixture owns the runner.
    // SAFETY: this moves the pointer once on the guarded disposable hosted desktop.
    assert_ne!(unsafe { SetCursorPos(x, y) }, 0);
}

fn words(text: &str) -> String {
    text.split(|character: char| !character.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join(" ")
}
