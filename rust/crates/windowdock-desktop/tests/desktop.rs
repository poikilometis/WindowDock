#![cfg(windows)]

use std::{
    env,
    io::Write as _,
    os::windows::fs::OpenOptionsExt as _,
    path::PathBuf,
    process::{Child, Command, Stdio},
    ptr::{null, null_mut},
    thread,
    time::{Duration, Instant},
};

use windowdock_agent::{Inbox, Provider, Status, current_ticks, session_key};
use windowdock_hook_setup::{HookAction, HookSetup, provider_config_path};
use windowdock_profile::{Profile, ProfileStore, SavedPanel, new_id, now_utc_ticks};
use windowdock_projects::{EnvironmentEntry, ProjectCommand, ProjectProfile, write_projects};
use windowdock_windows::{WindowHandle, candidate_for, enumerate_windows};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::{COLOR_WINDOW, GetSysColorBrush},
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::*,
    },
    core::w,
};

const FIXTURE_CLASS: *const u16 = w!("WindowDock.Rust.TestFixture");
const TITLE_VARIABLE: &str = "WINDOWDOCK_DESKTOP_TEST_TITLE";
const WHEEL_MARKER: *const u16 = w!("WindowDock.Rust.FixtureWheel");
const WAIT: Duration = Duration::from_secs(8);

#[path = "desktop/accessibility.rs"]
mod accessibility;
#[path = "desktop/capture.rs"]
mod capture;
#[path = "desktop/gesture.rs"]
mod gesture;
#[path = "desktop/hooks.rs"]
mod hooks;
#[path = "desktop/inbox.rs"]
mod inbox;
#[path = "desktop/presentation.rs"]
mod presentation;
#[path = "desktop/projects.rs"]
mod projects;

fn test_executable() -> PathBuf {
    env::var_os("WINDOWDOCK_TEST_PACKAGED_EXE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_windowdock")))
}
#[path = "desktop/task.rs"]
mod task;
#[path = "desktop/toolbar.rs"]
mod toolbar;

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

struct ProjectFixture(String);

impl Drop for ProjectFixture {
    fn drop(&mut self) {
        let expected = env::current_exe().unwrap_or_default();
        if let Ok(windows) = enumerate_windows(true) {
            for window in windows.into_iter().filter(|window| {
                window.title == self.0 && std::path::Path::new(&window.executable_path) == expected
            }) {
                // SAFETY: The exact executable and fresh random title identify this test's launched window.
                unsafe {
                    PostMessageW(window.handle.0 as HWND, WM_CLOSE, 0, 0);
                }
            }
        }
    }
}

fn fixture_hook(executable: &std::path::Path, profile: &std::path::Path, conversation: &str) {
    let payload = serde_json::json!({
        "hook_event_name": "Notification",
        "notification_type": "permission_prompt",
        "session_id": conversation,
        "cwd": profile.join("Тестовый проект"),
        "prompt": "private text must never persist",
    });
    let mut child = Command::new(executable)
        .args(["--agent-hook", "claude", "--event", "Notification"])
        .env("WINDOWDOCK_DATA_DIR", profile)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.to_string().as_bytes())
        .unwrap();
    assert!(child.wait().unwrap().success());
}

fn mcp_query(
    executable: &std::path::Path,
    profile: &std::path::Path,
    option: &str,
    tool: &str,
) -> serde_json::Value {
    let mut child = Command::new(executable)
        .arg(option)
        .arg("--data-dir")
        .arg(profile)
        .args(["--language", "en"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(
        child.stdin.take().unwrap(),
        "{}",
        serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":tool}})
    )
    .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let reply: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(reply["id"], 1);
    reply["result"].clone()
}

fn generated_hook(executable: &std::path::Path, profile: &std::path::Path, conversation: &str) {
    let project = tempfile::tempdir().unwrap();
    let setup = HookSetup::new(project.path(), executable, profile).unwrap();
    assert_eq!(
        setup
            .apply(&[Provider::Codex], HookAction::Install)
            .unwrap(),
        1
    );
    let config: serde_json::Value = serde_json::from_slice(
        &std::fs::read(project.path().join(provider_config_path(Provider::Codex))).unwrap(),
    )
    .unwrap();
    let encoded = config["hooks"]["Stop"][0]["hooks"][0]["commandWindows"]
        .as_str()
        .unwrap()
        .strip_prefix("powershell.exe -NoLogo -NoProfile -NonInteractive -EncodedCommand ")
        .unwrap();
    let shell = std::path::PathBuf::from(env::var_os("SystemRoot").unwrap())
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let mut child = Command::new(shell)
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-EncodedCommand",
            encoded,
        ])
        .env_remove("WINDOWDOCK_DATA_DIR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let payload = serde_json::json!({"hook_event_name":"Stop","session_id":conversation,"cwd":project.path()});
    child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.to_string().as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "{}");
    assert_eq!(
        setup.apply(&[Provider::Codex], HookAction::Remove).unwrap(),
        1
    );
}

fn agent_card(host: HWND) -> HWND {
    unsafe extern "system" fn find(hwnd: HWND, data: LPARAM) -> i32 {
        // SAFETY: EnumThreadWindows is synchronous and provides the writable local data pointer.
        let pair = unsafe { &mut *(data as *mut (HWND, HWND)) };
        let mut class = [0; 48];
        // SAFETY: The class buffer can hold the requested UTF-16 units.
        unsafe {
            let count = GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32);
            if GetWindow(hwnd, GW_OWNER) == pair.0
                && count > 0
                && IsWindowVisible(hwnd) != 0
                && String::from_utf16_lossy(&class[..count as usize]) == "WindowDock.Rust.AgentCard"
            {
                pair.1 = hwnd;
                return 0;
            }
        }
        1
    }
    let mut found = (host, null_mut());
    // SAFETY: The host belongs to the test process and the callback never escapes.
    unsafe {
        let thread = GetWindowThreadProcessId(host, null_mut());
        EnumThreadWindows(thread, Some(find), (&raw mut found) as LPARAM);
    }
    found.1
}

#[test]
fn desktop_reconnects_moves_hides_and_returns_live_windows() {
    let _desktop = capture::DESKTOP_TESTS
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let directory = tempfile::tempdir().expect("isolated test profile");
    let first_title = format!("Fixture A {}", new_id());
    let second_title = format!("Fixture B {}", new_id());
    let launched_fixture = ProjectFixture(format!("Fixture project {}", new_id()));
    let mut fixture = Command::new(env::current_exe().unwrap());
    fixture.args(["--exact", "fixture_window", "--ignored", "--nocapture"]);
    let first = start(fixture.env(TITLE_VARIABLE, &first_title), &first_title);
    let second = start(fixture.env(TITLE_VARIABLE, &second_title), &second_title);
    let original = bounds(first.window);
    let mut profile = Profile::default();
    profile.settings.workspace_mcp_enabled = true;
    let workspace = profile.settings.current().id.clone();
    let project_tab = profile
        .settings
        .new_workspace("Fixture résumé 窗口")
        .id
        .clone();
    let mut project = ProjectProfile::new(project_tab);
    project.restore_on_startup = true;
    let command = ProjectCommand {
        name: "Reopen fixture".to_owned(),
        executable: env::current_exe().unwrap().to_string_lossy().into_owned(),
        arguments: "--exact fixture_window --ignored --nocapture".to_owned(),
        directory: directory.path().to_string_lossy().into_owned(),
        title_pattern: launched_fixture.0.clone(),
        environment: vec![EnvironmentEntry {
            key: TITLE_VARIABLE.to_owned(),
            value: launched_fixture.0.clone(),
            ..EnvironmentEntry::default()
        }],
        ..ProjectCommand::new()
    };
    let command_id = command.id.clone();
    project.commands.push(command);
    write_projects(&mut profile, &[project]).unwrap();
    profile.groups.panels = vec![
        saved(first.window, &workspace, 0),
        saved(second.window, &workspace, 1),
    ];
    let fixture_session = "12345678-9abc-4def-9123-456789abcdef";
    let key = session_key(Provider::Claude, fixture_session);
    let codex_key = session_key(Provider::Codex, fixture_session);
    profile.groups.panels[0].hook_sessions = vec![key.clone(), codex_key.clone()];
    let store = ProfileStore::new(directory.path().to_path_buf());
    store.save(&profile).unwrap();
    let install = directory.path().join("install");
    std::fs::create_dir(&install).unwrap();
    let executable = install.join("WindowDock.exe");
    std::fs::copy(test_executable(), &executable).unwrap();
    let disabled = mcp_query(&executable, directory.path(), "--mcp", "list_workspaces");
    assert_eq!(
        disabled["isError"], true,
        "local MCP must not expose saved profile data while the app is closed"
    );
    std::fs::write(
        install.join("WindowDock.integration.json"),
        include_bytes!("../../../../WindowDock.integration.json"),
    )
    .unwrap();
    fixture_hook(&executable, directory.path(), fixture_session);
    let outbox = directory.path().join("agent-outbox");
    assert_eq!(std::fs::read_dir(&outbox).unwrap().count(), 1);
    let update_lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .share_mode(0)
        .open(install.join(".windowdock-update.lock"))
        .unwrap();
    let mut launch = Command::new(&executable);
    let mut desktop = start(
        launch
            .arg("--update-restart")
            .arg("--data-dir")
            .arg(directory.path())
            .args(["--language", "en"]),
        "WindowDock",
    );
    assert!(wait_for(|| {
        // SAFETY: The tested HWND belongs to the isolated restarted process, and the property is an integer PID.
        unsafe {
            GetPropW(desktop.window, w!("WindowDock.PortableUpdateReady")) as u32
                == desktop.process.id()
        }
    }));
    let legacy_probe = Command::new(&executable)
        .args([
            "--agent-status",
            "probe",
            "--hwnd",
            &(desktop.window as isize).to_string(),
        ])
        .env_remove("WINDOWDOCK_DATA_DIR")
        .status()
        .unwrap();
    assert!(
        legacy_probe.success(),
        "a legacy update worker must detect the ready profile-scoped app"
    );
    drop(update_lock);
    assert!(
        wait_for(|| owner(first.window) == desktop.window
            && owner(second.window) == desktop.window
            && visible(first.window)
            && visible(second.window)),
        "saved HWNDs should reconnect on launch"
    );
    assert_ne!(bounds(first.window).left, bounds(second.window).left);
    assert!(
        wait_for(|| store
            .load()
            .is_ok_and(|loaded| loaded.profile.groups.panels.iter().any(|panel| {
                panel.command_id.as_deref() == Some(&command_id)
                    && panel.title == launched_fixture.0
                    && panel.agent_id.is_some()
                    && owner(panel.handle as HWND) == desktop.window
            }))),
        "startup project must launch its saved command and connect the actual window"
    );
    let active = mcp_query(
        &executable,
        directory.path(),
        "--workspace-mcp",
        "list_workspaces",
    );
    assert_eq!(active["isError"], false);
    let active: serde_json::Value =
        serde_json::from_str(active["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(active[0]["id"], workspace);
    assert_eq!(active[0]["selected"], true);
    assert_eq!(active[0]["panels"], 2);
    assert_eq!(active[1]["name"], "Fixture résumé 窗口");
    assert_eq!(active[1]["panels"], 1);
    let alternate = directory.path().join("another profile");
    let isolated = mcp_query(
        &executable,
        &alternate,
        "--workspace-mcp",
        "list_workspaces",
    );
    assert_eq!(
        isolated["isError"], true,
        "MCP must never read another profile"
    );
    assert!(
        !alternate.exists(),
        "an MCP query must not create a profile"
    );

    let panel_id = &profile.groups.panels[0].id;
    assert!(
        wait_for(|| {
            let inbox = Inbox::open(directory.path(), current_ticks()).unwrap();
            let Some(event) = inbox.recent(current_ticks()).find(|event| event.key == key) else {
                return false;
            };
            assert_eq!(event.panel_id.as_ref(), Some(panel_id));
            event.status == Status::Waiting && std::fs::read_dir(&outbox).unwrap().count() == 0
        }),
        "offline notification must be acknowledged after it is stored for the correct panel"
    );
    let status = Command::new(&executable)
        .args([
            "--agent-status",
            "done",
            "--hwnd",
            &(first.window as i64).to_string(),
        ])
        .env("WINDOWDOCK_DATA_DIR", directory.path())
        .status()
        .unwrap();
    assert!(status.success());
    generated_hook(&executable, directory.path(), fixture_session);
    let inbox = Inbox::open(directory.path(), current_ticks()).unwrap();
    assert!(
        inbox
            .recent(current_ticks())
            .any(|event| event.status == Status::Done && event.panel_id.as_ref() == Some(panel_id))
    );
    assert!(
        inbox
            .recent(current_ticks())
            .any(|event| event.key == codex_key
                && event.status == Status::Done
                && event.panel_id.as_ref() == Some(panel_id))
    );
    let persisted = std::fs::read_to_string(directory.path().join("agent-inbox.json")).unwrap();
    assert!(!persisted.contains("private text must never persist"));
    click_tab(desktop.window, 5);
    let mut card = null_mut();
    assert!(
        wait_for(|| {
            card = agent_card(desktop.window);
            !card.is_null()
        }),
        "inbox must open as an owned popup"
    );
    // SAFETY: The card and listbox were found under the fixture's own desktop process.
    let rows = unsafe { SendMessageW(GetDlgItem(card, 110), LB_GETCOUNT, 0, 0) };
    assert_eq!(rows, 3);
    click_tab(card, 5);
    assert!(wait_for(|| Inbox::open(directory.path(), current_ticks())
        .unwrap()
        .unread(current_ticks())
        .count()
        == 2));
    click_tab(card, 8);
    assert!(wait_for(|| agent_card(desktop.window).is_null()));

    click_tab(desktop.window, 101);
    assert!(wait_for(
        || !visible(first.window) && !visible(second.window)
    ));
    click_tab(desktop.window, 5);
    assert!(wait_for(|| {
        card = agent_card(desktop.window);
        !card.is_null()
    }));
    click_tab(card, 4);
    assert!(wait_for(|| visible(first.window) && visible(second.window)));
    assert!(
        wait_for(|| {
            let inbox = Inbox::open(directory.path(), current_ticks()).unwrap();
            let unread = inbox.unread(current_ticks()).count();
            // SAFETY: This reads the foreground state only, after routing the test's own windows.
            let focused = unsafe { GetForegroundWindow() } == first.window;
            if focused {
                unread == 1
            } else {
                unread == 2 && !agent_card(desktop.window).is_null()
            }
        }),
        "an inbox click must reveal the correct tab, and keep the event unread if activation is denied"
    );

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
    let status = Command::new(&executable)
        .args([
            "--agent-status",
            "waiting",
            "--hwnd",
            &(first.window as i64).to_string(),
            "--message",
            "private live command payload",
        ])
        .env("WINDOWDOCK_DATA_DIR", directory.path())
        .status()
        .unwrap();
    assert!(status.success());
    assert!(wait_for(|| {
        let attention = mcp_query(
            &executable,
            directory.path(),
            "--workspace-mcp",
            "list_agent_attention",
        );
        let Some(text) = attention["content"][0]["text"].as_str() else {
            return false;
        };
        assert!(!text.contains("private live command payload"));
        let data: serde_json::Value = serde_json::from_str(text).unwrap();
        data["local"]
            .as_array()
            .unwrap()
            .iter()
            .any(|session| session["status"] == "waiting")
    }));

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
    assert_eq!(store.load().unwrap().profile.groups.panels.len(), 3);
}

#[test]
#[ignore = "spawned only by the desktop integration test"]
fn fixture_window() {
    let name = title(&env::var(TITLE_VARIABLE).unwrap());
    if let Some(probe) = env::var_os(task::WORKDIR_PROBE) {
        std::fs::write(
            probe,
            env::current_dir().unwrap().to_string_lossy().as_bytes(),
        )
        .unwrap();
    }
    // SAFETY: The class and window caption are NUL-terminated. The test owns its class and message loop.
    unsafe {
        let instance = GetModuleHandleW(null());
        let class = WNDCLASSW {
            hInstance: instance,
            lpszClassName: FIXTURE_CLASS,
            lpfnWndProc: Some(fixture_proc),
            hbrBackground: GetSysColorBrush(COLOR_WINDOW),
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
        if message == WM_MOUSEWHEEL {
            SetPropW(window, WHEEL_MARKER, wp as _);
            return 0;
        }
        DefWindowProcW(window, message, wp, lp)
    }
}
