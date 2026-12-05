use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    ptr::null_mut,
    thread,
    time::{Duration, Instant},
};

use windowdock_l10n::Locale;
use windowdock_projects::{ProjectCommand, find_git};
use windows_sys::Win32::{
    Foundation::{HWND, WPARAM},
    UI::WindowsAndMessaging::*,
};

use super::{BASE, BRANCH, DESTINATION, ISSUE, LABEL, Launcher, show};
use crate::desktop::ui::wide;

struct DialogWindow(HWND);

impl Drop for DialogWindow {
    fn drop(&mut self) {
        // SAFETY: this targets the unique wizard created by the test.
        unsafe { PostMessageW(self.0, WM_CLOSE, 0, 0) };
    }
}

fn git(path: &Path, args: &[&str]) {
    let result = Command::new(find_git().expect("Git is installed"))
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
        .expect("run Git");
    assert!(
        result.status.success(),
        "Git: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

fn wait_until(timeout: Duration, mut check: impl FnMut() -> bool) {
    let start = Instant::now();
    loop {
        if check() {
            return;
        }
        assert!(
            start.elapsed() < timeout,
            "The test wizard did not become ready."
        );
        thread::sleep(Duration::from_millis(15));
    }
}

#[test]
fn wizard_uses_the_real_repository_and_creates_a_task_profile() {
    let scratch = tempfile::tempdir().unwrap();
    let repository = scratch.path().join("Source repository");
    fs::create_dir(&repository).unwrap();
    git(&repository, &["init", "-b", "main"]);
    fs::write(repository.join("seed.txt"), b"base").unwrap();
    git(&repository, &["add", "--", "seed.txt"]);
    git(&repository, &["commit", "-m", "Base fixture"]);
    let executable = std::env::current_exe().unwrap();
    let directory = repository.to_string_lossy().into_owned();
    let launcher = Launcher {
        label: "Fixture launcher".into(),
        workspace: "fixture-tab".into(),
        command: ProjectCommand {
            directory,
            executable: executable.to_string_lossy().into_owned(),
            ..ProjectCommand::new()
        },
    };
    let locale = Locale::from_name("en");
    let caption = wide(locale.get("TaskFlow.NewAgent"));
    let thread = thread::spawn(move || {
        show(null_mut(), locale, &[launcher], 0)
            .unwrap()
            .expect("accept task")
    });
    let mut selected = null_mut();
    wait_until(Duration::from_secs(8), || {
        let mut candidate = null_mut();
        loop {
            let mut pid = 0;
            // SAFETY: all pointers are owned UTF-16 or writable scalars. The
            // test accepts only a native modal control in its own process.
            unsafe {
                candidate = FindWindowExW(null_mut(), candidate, null_mut(), caption.as_ptr());
                if candidate.is_null() {
                    return false;
                }
                GetWindowThreadProcessId(candidate, &mut pid);
                if pid == std::process::id()
                    && IsWindowVisible(candidate) != 0
                    && !GetDlgItem(candidate, i32::from(BASE)).is_null()
                {
                    selected = candidate;
                    return SendDlgItemMessageW(candidate, i32::from(BASE), CB_GETCOUNT, 0, 0) == 1;
                }
            }
        }
    });
    let dialog = DialogWindow(selected);
    let name = wide("Review Unicode β");
    let issue = wide("https://github.com/example/tasks/issues/17");
    let destination = scratch.path().join("isolated task worktree");
    let destination_text = wide(&destination.to_string_lossy());
    // SAFETY: all controls belong to the same test process and the strings
    // remain live through these synchronous WM_SETTEXT calls.
    unsafe {
        assert_ne!(
            SetDlgItemTextW(dialog.0, i32::from(LABEL), name.as_ptr()),
            0
        );
        assert_ne!(
            SetDlgItemTextW(dialog.0, i32::from(ISSUE), issue.as_ptr()),
            0
        );
        assert_ne!(
            SetDlgItemTextW(dialog.0, i32::from(DESTINATION), destination_text.as_ptr()),
            0
        );
        let mut name = [0_u16; 101];
        let length = GetDlgItemTextW(
            dialog.0,
            i32::from(BRANCH),
            name.as_mut_ptr(),
            name.len() as i32,
        );
        assert_eq!(
            String::from_utf16_lossy(&name[..length as usize]),
            "task/review-unicode-β"
        );
        assert_ne!(PostMessageW(dialog.0, WM_COMMAND, IDOK as WPARAM, 0), 0);
    }
    let request = thread.join().unwrap();
    assert_eq!(request.source, "main");
    assert_eq!(request.destination, destination);
    let result = request
        .repository
        .create_worktree(&request.source, &request.branch, &request.destination)
        .unwrap();
    let project = result.project(
        &request.launcher.workspace,
        &request.label,
        &request.launcher.command,
        request.issue.as_deref(),
    );
    assert_eq!(project.name, "Review Unicode β");
    assert_eq!(PathBuf::from(&project.commands[0].directory), destination);
    assert_eq!(
        project.commands[0].task_issue_url.as_deref(),
        Some("https://github.com/example/tasks/issues/17")
    );
    assert!(project.commands[0].task_base_commit.is_some());
    assert!(result.directory.join("seed.txt").is_file());
    assert_eq!(fs::read(repository.join("seed.txt")).unwrap(), b"base");
}
