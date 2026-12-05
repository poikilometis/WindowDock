#![cfg(windows)]

use std::{
    env,
    process::{Child, Command},
    ptr::{null, null_mut},
    thread,
    time::{Duration, Instant},
};

use windowdock_profile::{Profile, ProfileStore, SavedPanel, new_id, now_utc_ticks};
use windowdock_windows::{WindowHandle, candidate_for, enumerate_windows};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::*,
    },
    core::w,
};

const FIXTURE_CLASS: *const u16 = w!("WindowDock.Rust.TestFixture");
const TITLE_VARIABLE: &str = "WINDOWDOCK_DESKTOP_TEST_TITLE";
const WAIT: Duration = Duration::from_secs(8);

struct App {
    process: Child,
    window: HWND,
}

impl Drop for App {
    fn drop(&mut self) {
        if !self.window.is_null() && self.process.try_wait().is_ok_and(|status| status.is_none()) {
            // SAFETY: The HWND was resolved by this fixture using this child's process id.
            unsafe {
                PostMessageW(self.window, WM_CLOSE, 0, 0);
            }
        }
        if !wait_for(|| self.process.try_wait().is_ok_and(|status| status.is_some())) {
            let _ = self.process.kill();
            let _ = self.process.wait();
        }
    }
}

fn wait_for(mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + WAIT;
    loop {
        if condition() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(25));
    }
}

fn title(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn start(command: &mut Command, caption: &str) -> App {
    let mut app = App {
        process: command.spawn().expect("launch fixture"),
        window: null_mut(),
    };
    assert!(
        wait_for(|| {
            let windows = enumerate_windows(true).expect("enumerate isolated test windows");
            if let Some(window) = windows
                .into_iter()
                .find(|window| window.process_id == app.process.id() && window.title == caption)
            {
                app.window = window.handle.0 as HWND;
            }
            !app.window.is_null()
        }),
        "{caption} (PID {}) did not become visible; status: {:?}",
        app.process.id(),
        app.process.try_wait()
    );
    app
}

fn saved(hwnd: HWND, workspace: &str, order: usize) -> SavedPanel {
    let candidate =
        candidate_for(WindowHandle(hwnd as _), false).expect("catalog finds test fixture");
    SavedPanel {
        id: new_id(),
        workspace_id: workspace.to_owned(),
        order,
        title: candidate.title,
        class_name: candidate.class_name,
        process_name: candidate.process_name,
        handle: candidate.handle.0 as i64,
        process_id: candidate.process_id,
        process_start_ticks: candidate.process_start_ticks as i64,
        last_seen_utc: now_utc_ticks(),
        ..SavedPanel::default()
    }
}

fn click_tab(window: HWND, id: i32) {
    let mut result = 0;
    // SAFETY: The button belongs to the test's host, and the result pointer lives through the timed send.
    unsafe {
        let button = GetDlgItem(window, id);
        assert!(!button.is_null());
        assert_ne!(
            SendMessageTimeoutW(button, BM_CLICK, 0, 0, SMTO_ABORTIFHUNG, 3000, &mut result),
            0
        );
    }
}

fn bounds(window: HWND) -> RECT {
    let mut bounds = RECT::default();
    // SAFETY: The output storage is writable for the duration of this Win32 read.
    assert_ne!(unsafe { GetWindowRect(window, &mut bounds) }, 0);
    bounds
}

fn visible(window: HWND) -> bool {
    // SAFETY: This queries the native state of a fixture-owned HWND.
    unsafe { IsWindowVisible(window) != 0 }
}

fn owner(window: HWND) -> HWND {
    // SAFETY: This queries the native owner of a fixture-owned HWND.
    unsafe { GetWindow(window, GW_OWNER) }
}

#[test]
fn desktop_reconnects_moves_hides_and_returns_live_windows() {
    let directory = tempfile::tempdir().expect("isolated test profile");
    let first_title = format!("Fixture A {}", new_id());
    let second_title = format!("Fixture B {}", new_id());
    let mut fixture = Command::new(env::current_exe().unwrap());
    fixture.args(["--exact", "fixture_window", "--ignored", "--nocapture"]);
    let first = start(fixture.env(TITLE_VARIABLE, &first_title), &first_title);
    let second = start(fixture.env(TITLE_VARIABLE, &second_title), &second_title);
    let original = bounds(first.window);
    let mut profile = Profile::default();
    let workspace = profile.settings.current().id.clone();
    profile.settings.new_workspace("Fixture tab 2");
    profile.groups.panels = vec![
        saved(first.window, &workspace, 0),
        saved(second.window, &workspace, 1),
    ];
    let store = ProfileStore::new(directory.path().to_path_buf());
    store.save(&profile).unwrap();
    let mut launch = Command::new(env!("CARGO_BIN_EXE_windowdock"));
    let mut desktop = start(launch.arg("--data-dir").arg(directory.path()), "WindowDock");
    assert!(
        wait_for(|| owner(first.window) == desktop.window
            && owner(second.window) == desktop.window
            && visible(first.window)
            && visible(second.window)),
        "saved HWNDs should reconnect on launch"
    );
    assert_ne!(bounds(first.window).left, bounds(second.window).left);

    click_tab(desktop.window, 101);
    assert!(wait_for(
        || !visible(first.window) && !visible(second.window)
    ));
    click_tab(desktop.window, 100);
    assert!(wait_for(|| visible(first.window) && visible(second.window)));

    let before = bounds(first.window);
    let host = bounds(desktop.window);
    // SAFETY: The host belongs to the isolated test. Asynchronous movement avoids waiting on its message loop.
    unsafe {
        SetWindowPos(
            desktop.window,
            null_mut(),
            host.left + 29,
            host.top + 17,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
        );
    }
    assert!(wait_for(|| bounds(first.window).left == before.left + 29
        && bounds(first.window).top == before.top + 17));

    // SAFETY: The message targets the test's own application, which restores its fixtures before exiting.
    unsafe {
        PostMessageW(desktop.window, WM_CLOSE, 0, 0);
    }
    assert!(
        wait_for(|| desktop.process.try_wait().unwrap().is_some()),
        "host did not close normally"
    );
    desktop.window = null_mut();
    assert!(owner(first.window).is_null() && owner(second.window).is_null());
    assert!(visible(first.window) && visible(second.window));
    assert_eq!(
        (original.left, original.top),
        (bounds(first.window).left, bounds(first.window).top)
    );
    assert_eq!(store.load().unwrap().profile.groups.panels.len(), 2);
}

#[test]
#[ignore = "spawned only by the desktop integration test"]
fn fixture_window() {
    let name = title(&env::var(TITLE_VARIABLE).unwrap());
    // SAFETY: The class and window caption are NUL-terminated. The test owns its class and message loop.
    unsafe {
        let instance = GetModuleHandleW(null());
        let class = WNDCLASSW {
            hInstance: instance,
            lpszClassName: FIXTURE_CLASS,
            lpfnWndProc: Some(fixture_proc),
            ..WNDCLASSW::default()
        };
        assert_ne!(RegisterClassW(&class), 0);
        let window = CreateWindowExW(
            0,
            FIXTURE_CLASS,
            name.as_ptr(),
            WS_VISIBLE | WS_OVERLAPPEDWINDOW,
            160,
            170,
            400,
            290,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        assert!(!window.is_null());
        let mut message = MSG::default();
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

unsafe extern "system" fn fixture_proc(
    window: HWND,
    message: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    // SAFETY: The window procedure gets these parameters directly from user32. It runs on its owning thread.
    unsafe {
        if message == WM_DESTROY {
            PostQuitMessage(0);
            return 0;
        }
        DefWindowProcW(window, message, wp, lp)
    }
}
