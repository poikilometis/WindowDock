use std::{
    ptr::null_mut,
    thread,
    time::{Duration, Instant},
};

use windowdock_profile::{Profile, ProfileStore, ResetOptions, WorkspaceSnapshot};
use windowdock_windows::WindowHandle;
use windows_sys::Win32::UI::{
    Controls::{BST_CHECKED, BST_UNCHECKED, CheckDlgButton, IsDlgButtonChecked},
    Input::KeyboardAndMouse::IsWindowEnabled,
};

use super::{
    Desktop, Locale, SAVED, SCOPE, preview_snapshot,
    reset::{ALL, FIRST_CATEGORY, reset_dialog},
    wide,
};
use crate::desktop::session::Session;
use windows_sys::{
    Win32::{Foundation::HWND, UI::WindowsAndMessaging::*},
    core::w,
};

fn fixture_dialog(title: &str, control: u16, worker: &thread::JoinHandle<impl Send>) -> HWND {
    let title = wide(title);
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        let mut after = null_mut();
        loop {
            // SAFETY: Walk visible dialogs with this title in the test process and wait
            // for the designated child to be initialized before sending it test commands.
            unsafe {
                let window = FindWindowExW(null_mut(), after, std::ptr::null(), title.as_ptr());
                if window.is_null() {
                    break;
                }
                after = window;
                let mut pid = 0;
                if GetWindowThreadProcessId(window, &mut pid) != 0
                    && pid == std::process::id()
                    && IsWindowVisible(window) != 0
                    && !GetDlgItem(window, i32::from(control)).is_null()
                {
                    return window;
                }
            }
        }
        assert!(
            Instant::now() < until && !worker.is_finished(),
            "profile dialog did not open"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn profile_reset_requires_a_selection_and_preserves_exact_selected_flags() {
    let locale = Locale::default();
    let worker = thread::spawn(move || reset_dialog(null_mut(), locale, "Test profile"));
    let dialog = fixture_dialog(locale.get("ProfileReset.Title"), FIRST_CATEGORY, &worker);
    // SAFETY: The fixture owns the dialog on its worker thread. These synchronous control
    // messages simulate choosing categories and accepting without sending keyboard input.
    unsafe {
        assert_eq!(IsWindowEnabled(GetDlgItem(dialog, IDOK)), 0);
        CheckDlgButton(dialog, i32::from(ALL), BST_CHECKED);
        SendMessageW(dialog, WM_COMMAND, usize::from(ALL), 0);
        assert_eq!(
            IsDlgButtonChecked(dialog, i32::from(FIRST_CATEGORY)),
            BST_CHECKED
        );
        assert_ne!(IsWindowEnabled(GetDlgItem(dialog, IDOK)), 0);
        let pending = FIRST_CATEGORY + 2;
        CheckDlgButton(dialog, i32::from(pending), BST_UNCHECKED);
        SendMessageW(dialog, WM_COMMAND, usize::from(pending), 0);
        assert_eq!(IsDlgButtonChecked(dialog, i32::from(ALL)), BST_UNCHECKED);
        SendMessageW(dialog, WM_COMMAND, IDOK as usize, 0);
    }
    let selected = worker.join().unwrap().unwrap().unwrap();
    assert_eq!(
        selected.bits(),
        ResetOptions::ALL.bits() ^ ResetOptions::PENDING_WINDOWS.bits()
    );
}

#[test]
fn reset_close_preserves_the_request_and_saves_changes_outside_its_scope() {
    struct FixtureHost(HWND);
    impl Drop for FixtureHost {
        fn drop(&mut self) {
            // SAFETY: This fixture owns the hidden HWND on this thread.
            unsafe { DestroyWindow(self.0) };
        }
    }
    // SAFETY: STATIC is always available. The fixture leaves this private,
    // non-activating top-level window hidden for the full check.
    let host = FixtureHost(unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("STATIC"),
            w!("WindowDock reset close fixture"),
            WS_POPUP,
            0,
            0,
            720,
            410,
            null_mut(),
            null_mut(),
            null_mut(),
            std::ptr::null(),
        )
    });
    assert!(!host.0.is_null());
    let profile = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(profile.path());
    let session = Session::open(WindowHandle(host.0 as _), store.clone()).unwrap();
    let mut desktop = Desktop::new(host.0, session, Locale::default()).unwrap();
    desktop.session.profile.settings.reopen_terminal = true;
    desktop.session.changed();
    desktop.session.autosave().unwrap();
    desktop.session.profile.settings.workspaces[0].name = "Unsaved workspace".into();
    desktop.session.changed();

    desktop.queue_profile_reset(ResetOptions::STARTUP).unwrap();
    assert!(desktop.restart_for_reset);
    let mut message = MSG::default();
    // SAFETY: Consume only the close posted to this fixture, then exercise the
    // same close method used by the application's window procedure.
    let posted = unsafe { PeekMessageW(&mut message, host.0, WM_CLOSE, WM_CLOSE, PM_REMOVE) };
    assert_ne!(posted, 0);
    desktop.save_and_close().unwrap();
    drop(desktop);

    assert_eq!(store.apply_pending_reset().unwrap(), ResetOptions::STARTUP);
    let reopened = store.load().unwrap().profile;
    assert!(!reopened.settings.reopen_terminal);
    assert_eq!(reopened.settings.current().name, "Unsaved workspace");
}

#[test]
fn workspace_snapshot_preview_selects_a_saved_tab() {
    let locale = Locale::default();
    let mut profile = Profile::default();
    let chosen = profile
        .settings
        .new_workspace("Fixture snapshot tab")
        .id
        .clone();
    let snapshot = WorkspaceSnapshot::capture(&profile, "snapshot preview fixture");
    profile.settings.workspaces.retain(|tab| tab.id != chosen);
    let dialog_title = format!("{} · {}", locale.get("Snapshots.Preview"), snapshot.name);
    let worker = thread::spawn(move || preview_snapshot(null_mut(), locale, &profile, &snapshot));
    let dialog = fixture_dialog(&dialog_title, SCOPE, &worker);
    // SAFETY: The fixture verified this HWND belongs to the test process. All pointers
    // are writable and live for the duration of synchronous control messages.
    unsafe {
        SendDlgItemMessageW(dialog, i32::from(SCOPE), CB_SETCURSEL, 2, 0);
        let changed = usize::from(SCOPE) | ((CBN_SELCHANGE as usize) << 16);
        SendMessageW(dialog, WM_COMMAND, changed, 0);
        let mut text = [0; 512];
        let length = GetDlgItemTextW(
            dialog,
            i32::from(SAVED),
            text.as_mut_ptr(),
            text.len() as i32,
        );
        assert!(
            String::from_utf16_lossy(&text[..length as usize]).contains("Fixture snapshot tab")
        );
        SendMessageW(dialog, WM_COMMAND, IDOK as usize, 0);
    }
    assert_eq!(worker.join().unwrap().unwrap(), Some(Some(chosen)));
}
