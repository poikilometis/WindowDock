use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    ptr::null_mut,
};

use windowdock_agent::{Inbox, Status, current_ticks};
use windowdock_profile::{Profile, ProfileStore};
use windowdock_projects::{
    EnvironmentEntry, GitRepository, ProjectCommand, find_git, write_projects,
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::{Input::KeyboardAndMouse::IsWindowEnabled, WindowsAndMessaging::*},
};

use super::{
    ProjectFixture, TITLE_VARIABLE, agent_card,
    capture::{DESKTOP_TESTS, dialog, hotkey},
    click_tab, new_id, start, title, wait_for,
};

pub(super) const WORKDIR_PROBE: &str = "WINDOWDOCK_TEST_WORKDIR_PROBE";

fn git(path: &Path, args: &[&str]) {
    let result = Command::new(find_git().unwrap())
        .current_dir(path)
        .args([
            "-c",
            "user.name=WindowDock Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "Git: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

fn list_text(card: HWND) -> Option<String> {
    // SAFETY: the owner is the isolated app. LB_GETTEXT copies the validated
    // number of UTF-16 units into the retained output buffer.
    unsafe {
        let length = SendDlgItemMessageW(card, 110, LB_GETTEXTLEN, 0, 0);
        let length = usize::try_from(length)
            .ok()
            .filter(|length| *length <= 4096)?;
        let mut text = vec![0_u16; length + 1];
        let actual = SendDlgItemMessageW(card, 110, LB_GETTEXT, 0, text.as_mut_ptr() as LPARAM);
        let count = usize::try_from(actual)
            .ok()
            .filter(|count| *count <= length)?;
        Some(String::from_utf16_lossy(&text[..count]))
    }
}

#[test]
fn task_launcher_and_inbox_review_use_the_actual_git_worktree() {
    let _desktop = DESKTOP_TESTS
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let scratch = tempfile::tempdir().unwrap();
    let source = scratch.path().join("Source repository");
    let destination = scratch.path().join("Task worktree");
    let probe_path = scratch.path().join("launched-directory.txt");
    fs::create_dir(&source).unwrap();
    git(&source, &["init", "-b", "main"]);
    fs::write(source.join("a-tracked.txt"), "baseline\n").unwrap();
    git(&source, &["add", "--", "a-tracked.txt"]);
    git(&source, &["commit", "-m", "Base fixture"]);
    let checkout = GitRepository::inspect(&source)
        .unwrap()
        .create_worktree("main", "task/inbox-review", &destination)
        .unwrap();
    fs::write(destination.join("committed.txt"), "committed fixture\n").unwrap();
    git(&destination, &["add", "--", "committed.txt"]);
    git(&destination, &["commit", "-m", "Agent commit"]);
    fs::write(destination.join("a-tracked.txt"), "changed fixture\n").unwrap();
    fs::write(destination.join("untracked.txt"), "untracked fixture\n").unwrap();

    let fixture = ProjectFixture(format!("WindowDock task fixture {}", new_id()));
    let mut profile = Profile::default();
    profile.settings.shortcuts = Some(serde_json::json!([
        { "Key": 124, "Value": "Ctrl+Alt+Shift+F23" }
    ]));
    let command = ProjectCommand {
        executable: env::current_exe().unwrap().to_string_lossy().into(),
        arguments: "--ignored --exact fixture_window".into(),
        title_pattern: fixture.0.clone(),
        environment: vec![
            EnvironmentEntry {
                key: TITLE_VARIABLE.into(),
                value: fixture.0.clone(),
                ..EnvironmentEntry::default()
            },
            EnvironmentEntry {
                key: WORKDIR_PROBE.into(),
                value: probe_path.to_string_lossy().into_owned(),
                ..EnvironmentEntry::default()
            },
        ],
        ..ProjectCommand::new()
    };
    let mut task = checkout.project(
        &profile.settings.current().id,
        "Inbox review fixture",
        &command,
        Some("https://github.com/example/tasks/issues/17"),
    );
    task.restore_on_startup = true;
    let project_id = task.id.clone();
    write_projects(&mut profile, &[task]).unwrap();
    let store = ProfileStore::new(scratch.path().join("profile"));
    store.save(&profile).unwrap();
    let exe =
        env::var_os("WINDOWDOCK_TASK_TEST_EXE").map_or_else(super::test_executable, PathBuf::from);
    let app = start(
        Command::new(&exe)
            .arg("--data-dir")
            .arg(store.path())
            .args(["--language", "en"]),
        "WindowDock",
    );
    let mut panel = None;
    assert!(
        wait_for(|| {
            panel = store.load().ok().and_then(|saved| {
                saved.profile.groups.panels.into_iter().find(|panel| {
                    panel.project_id.as_deref() == Some(&project_id) && panel.handle != 0
                })
            });
            probe_path.is_file() && panel.is_some()
        }),
        "the task launcher did not create its native panel"
    );
    let recorded = PathBuf::from(fs::read_to_string(&probe_path).unwrap());
    assert_eq!(
        recorded.canonicalize().unwrap(),
        destination.canonicalize().unwrap()
    );
    hotkey(app.window, 124, 0x86);
    let search = dialog(app.window, "Find window", 336);
    assert!(
        wait_for(|| {
            // SAFETY: this reads the count of our own isolated modal's worktree selector.
            unsafe { SendDlgItemMessageW(search, 336, CB_GETCOUNT, 0, 0) >= 2 }
        }),
        "the task's worktree did not become available in search"
    );
    let query = title("task/inbox-review");
    // SAFETY: these commands target the fixture's worktree picker. WM_SETTEXT
    // synchronously copies the terminated query into the edit control.
    unsafe {
        assert_eq!(SendDlgItemMessageW(search, 336, CB_SETCURSEL, 1, 0), 1);
        SendMessageW(
            search,
            WM_COMMAND,
            336 | ((CBN_SELCHANGE as usize) << 16),
            0,
        );
        assert_ne!(
            SendDlgItemMessageW(search, 330, WM_SETTEXT, 0, query.as_ptr() as LPARAM),
            0
        );
        assert_eq!(SendDlgItemMessageW(search, 331, LB_GETCOUNT, 0, 0), 1);
        assert_ne!(PostMessageW(search, WM_COMMAND, IDCANCEL as WPARAM, 0), 0);
    }
    // SAFETY: this checks an opaque HWND from our own fixture dialog.
    assert!(wait_for(|| unsafe { IsWindow(search) == 0 }));
    let panel = panel.unwrap();
    assert!(
        Command::new(&exe)
            .args([
                "--agent-status",
                "done",
                "--hwnd",
                &panel.handle.to_string()
            ])
            .env("WINDOWDOCK_DATA_DIR", store.path())
            .status()
            .unwrap()
            .success()
    );
    assert!(
        wait_for(|| {
            Inbox::open(store.path(), current_ticks()).is_ok_and(|inbox| {
                inbox.recent(current_ticks()).any(|entry| {
                    entry.status == Status::Done
                        && entry.project_key.as_deref() == Some(&project_id)
                })
            })
        }),
        "the actual hook channel did not preserve the saved task identity"
    );

    click_tab(app.window, 5);
    let card = agent_card(app.window);
    assert!(!card.is_null());
    assert!(
        wait_for(|| {
            // SAFETY: the HWND belongs to the test's popup.
            let enabled = unsafe { IsWindowEnabled(GetDlgItem(card, 10)) != 0 };
            enabled
                && list_text(card)
                    .is_some_and(|text| text.contains("2 new") && text.contains("1 changed"))
        }),
        "completion did not show committed, untracked, and changed counts"
    );
    click_tab(card, 10);
    let mut review = null_mut();
    let caption = title("Worktree changes");
    assert!(wait_for(|| {
        let mut candidate = null_mut();
        loop {
            // SAFETY: search only the modal owned by this test's main window.
            unsafe {
                candidate = FindWindowExW(null_mut(), candidate, null_mut(), caption.as_ptr());
                if candidate.is_null() {
                    return false;
                }
                if GetWindow(candidate, GW_OWNER) == app.window
                    && IsWindowVisible(candidate) != 0
                    && !GetDlgItem(candidate, 431).is_null()
                {
                    review = candidate;
                    return SendDlgItemMessageW(candidate, 430, LB_GETCOUNT, 0, 0) == 3;
                }
            }
        }
    }));
    assert!(
        wait_for(|| {
            let mut buffer = vec![0_u16; 3000];
            // SAFETY: the preview copies its text into a fresh bounded buffer.
            let count = unsafe {
                SendDlgItemMessageW(
                    review,
                    431,
                    WM_GETTEXT,
                    buffer.len(),
                    buffer.as_mut_ptr() as LPARAM,
                )
            };
            let count = usize::try_from(count).unwrap_or_default().min(buffer.len());
            String::from_utf16_lossy(&buffer[..count]).contains("+changed fixture")
        }),
        "the first file's inline diff was not rendered"
    );
    // SAFETY: close the modal we found by owner before restarting the app fixture.
    unsafe { PostMessageW(review, WM_COMMAND, IDOK as WPARAM, 0) };
    assert_eq!(
        fs::read_to_string(source.join("a-tracked.txt")).unwrap(),
        "baseline\n"
    );
    assert!(!source.join("committed.txt").exists());
}
