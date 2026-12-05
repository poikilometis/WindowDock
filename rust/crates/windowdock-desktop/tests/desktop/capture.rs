use super::{App, TITLE_VARIABLE, bounds, new_id, owner, start, title, visible, wait_for};
use std::{env, process::Command, ptr::null_mut, sync::Mutex};

use serde_json::json;
use windowdock_profile::{Profile, ProfileStore};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        UI::{
            Input::KeyboardAndMouse::{
                MOD_ALT, MOD_CONTROL, MOD_SHIFT, RegisterHotKey, UnregisterHotKey,
            },
            WindowsAndMessaging::*,
        },
    },
    core::w,
};

pub(super) static DESKTOP_TESTS: Mutex<()> = Mutex::new(());

fn fixture(caption: &str) -> App {
    start(
        Command::new(env::current_exe().unwrap())
            .args(["--ignored", "--exact", "fixture_window"])
            .env(TITLE_VARIABLE, caption),
        caption,
    )
}

pub(super) fn dialog(owner: HWND, caption: &str, control: i32) -> HWND {
    let caption_utf16 = title(caption);
    let mut found = null_mut();
    assert!(
        wait_for(|| {
            let mut candidate = null_mut();
            loop {
                // SAFETY: this reads the native modal children created by this test's
                // host. The class and caption strings are NUL-terminated.
                unsafe {
                    candidate =
                        FindWindowExW(null_mut(), candidate, w!("#32770"), caption_utf16.as_ptr());
                    if candidate.is_null() {
                        break;
                    }
                    if GetWindow(candidate, GW_OWNER) == owner
                        && IsWindowVisible(candidate) != 0
                        && !GetDlgItem(candidate, control).is_null()
                    {
                        found = candidate;
                        return true;
                    }
                }
            }
            false
        }),
        "the test host did not open {caption:?}"
    );
    found
}

pub(super) fn hotkey(window: HWND, id: usize, key: u32) {
    let modifiers = MOD_ALT | MOD_CONTROL | MOD_SHIFT;
    // SAFETY: this targets the isolated host HWND. The payload matches the
    // registered Windows message and contains no pointers.
    unsafe {
        assert_ne!(
            PostMessageW(window, WM_HOTKEY, id, (modifiers | key << 16) as isize),
            0
        );
    }
}

fn choose_using_search(window: HWND, query: &str) {
    hotkey(window, 124, 0x86);
    let search = dialog(window, "Find window", 330);
    let query = title(query);
    // SAFETY: the UTF-16 input outlives the timed WM_SETTEXT to the fixture's
    // edit control. This system message marshals its text across processes.
    unsafe {
        let input = GetDlgItem(search, 330);
        assert_ne!(
            SendMessageTimeoutW(
                input,
                WM_SETTEXT,
                0,
                query.as_ptr() as LPARAM,
                SMTO_ABORTIFHUNG,
                3000,
                null_mut()
            ),
            0
        );
        assert_eq!(SendDlgItemMessageW(search, 331, LB_GETCOUNT, 0, 0), 1);
        assert_ne!(PostMessageW(search, WM_COMMAND, IDOK as WPARAM, 0), 0);
    }
}

#[test]
fn automatic_rules_and_global_search_operate_on_real_windows() {
    let _desktop = DESKTOP_TESTS
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let scratch = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(scratch.path().join("capture-profile"));
    let tag = format!("WindowDock capture fixture {}", new_id());
    let docked_title = format!("{tag} · Docked");
    let linked_title = format!("{tag} · Linked");
    let excluded_title = format!("{tag} · Excluded");
    let docked = fixture(&docked_title);
    let linked = fixture(&linked_title);
    let excluded = fixture(&excluded_title);
    let original_owners = [
        owner(docked.window),
        owner(linked.window),
        owner(excluded.window),
    ];
    let link_bounds = bounds(linked.window);
    let mut profile = Profile::default();
    let first = profile.settings.current().id.clone();
    let second = profile.settings.new_workspace("Fixture linked").id.clone();
    profile.settings.rules = vec![
        json!({"Id":"fixture-link","Name":"Link","Enabled":true,"TitlePattern":linked_title,"WorkspaceId":second,"Link":true}),
        json!({"Id":"fixture-include","Name":"Dock","Enabled":true,"TitlePattern":tag,"WorkspaceId":first}),
        json!({"Id":"fixture-exclude","Name":"Exclude","Enabled":true,"Exclude":true,"TitlePattern":excluded_title}),
    ];
    profile.settings.shortcuts = Some(json!([
        {"Key":124,"Value":"Ctrl+Alt+Shift+F23"},
        {"Key":125,"Value":"Ctrl+Alt+Shift+F22"},
        {"Key":129,"Value":"Ctrl+Alt+Shift+F21"}
    ]));
    store.save(&profile).unwrap();
    let exe = super::test_executable();
    let host = start(
        Command::new(&exe)
            .arg("--data-dir")
            .arg(store.path())
            .args(["--language", "en"]),
        "WindowDock",
    );
    assert!(
        wait_for(|| {
            owner(docked.window) == host.window
                && store
                    .load()
                    .is_ok_and(|saved| saved.profile.groups.panels.len() == 2)
        }),
        "running rules did not attach and link both fixtures"
    );
    assert_eq!(owner(linked.window), original_owners[1]);
    assert_eq!(owner(excluded.window), original_owners[2]);
    assert!(visible(linked.window) && visible(excluded.window));
    let now = bounds(linked.window);
    assert_eq!(
        (now.left, now.top, now.right, now.bottom),
        (
            link_bounds.left,
            link_bounds.top,
            link_bounds.right,
            link_bounds.bottom
        )
    );
    let saved = store.load().unwrap().profile;
    let linked_panel = saved
        .groups
        .panels
        .iter()
        .find(|panel| panel.linked)
        .unwrap();
    assert_eq!(linked_panel.workspace_id, second);
    assert_eq!(linked_panel.order, 0);

    let modifiers = MOD_ALT | MOD_CONTROL | MOD_SHIFT;
    // SAFETY: checks that the active host really registered its chosen
    // system-wide chord. If it unexpectedly did not, release our probe key.
    let held = unsafe {
        let registered = RegisterHotKey(null_mut(), 602, modifiers, 0x86);
        if registered != 0 {
            UnregisterHotKey(null_mut(), 602);
        }
        registered == 0
    };
    assert!(held, "the native search hotkey was not registered");
    choose_using_search(host.window, &linked_title);
    assert!(
        wait_for(|| {
            store
                .load()
                .is_ok_and(|saved| saved.profile.settings.selected_workspace == second)
        }),
        "search did not jump from the first tab to the linked panel"
    );
    assert_eq!(owner(linked.window), original_owners[1]);

    // New tab and Undo go through the ordinary control and global message handler.
    super::click_tab(host.window, 3);
    assert!(wait_for(|| store.load().is_ok_and(|saved| saved
        .profile
        .settings
        .workspaces
        .len()
        == 3)));
    hotkey(host.window, 125, 0x85);
    assert!(wait_for(|| store.load().is_ok_and(|saved| saved
        .profile
        .settings
        .workspaces
        .len()
        == 2)));
    let active_title = format!("WindowDock foreground fixture {}", new_id());
    let active = fixture(&active_title);
    let original = owner(active.window);
    // SAFETY: this tests the operating system's foreground policy on an isolated fixture.
    let foreground = unsafe {
        SetForegroundWindow(active.window);
        GetForegroundWindow() == active.window
    };
    if foreground {
        hotkey(host.window, 129, 0x84);
        let chooser = dialog(host.window, "Capture active window", 366);
        // SAFETY: these messages address only the destination chooser created by our test.
        unsafe {
            assert_eq!(SendDlgItemMessageW(chooser, 366, CB_GETCURSEL, 0, 0), 1);
            assert_ne!(PostMessageW(chooser, WM_COMMAND, IDOK as WPARAM, 0), 0);
        }
    } else {
        eprintln!(
            "Windows denied foreground activation. Testing the free slot through desktop search."
        );
        choose_using_search(host.window, &active_title);
    }
    assert!(
        wait_for(|| {
            owner(active.window) == host.window
                && store.load().is_ok_and(|saved| {
                    saved.profile.groups.panels.iter().any(|panel| {
                        panel.title == active_title
                            && panel.workspace_id == second
                            && panel.order == 1
                    })
                })
        }),
        "capture did not retain the original HWND and fill the free slot"
    );
    hotkey(host.window, 125, 0x85);
    assert!(
        wait_for(|| {
            owner(active.window) == original
                && store
                    .load()
                    .is_ok_and(|saved| saved.profile.groups.panels.len() == 2)
        }),
        "undo did not return the captured window"
    );
    drop(host);
    assert_eq!(owner(docked.window), original_owners[0]);
    assert!(visible(docked.window) && visible(linked.window) && visible(excluded.window));
}
