use std::{env, process::Command};

use windowdock_profile::{Profile, ProfileStore};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::{
        Input::KeyboardAndMouse::{VK_END, VK_F1},
        WindowsAndMessaging::*,
    },
};

use super::{
    App, TITLE_VARIABLE, bounds,
    capture::{DESKTOP_TESTS, dialog},
    click_tab, new_id, owner, saved, start, title, visible, wait_for,
};

const GRID: i32 = 9;
const MAGNET: i32 = 10;
const STACK: i32 = 11;
const FIRST_TAB: i32 = 100;
const FIRST_PANE: i32 = 1_000;
const RENAME_FIELD: i32 = 200;
const HELP_TEXT: i32 = 204;

#[test]
fn compact_toolbar_and_overflow_tabs_work_on_the_windows_desktop() {
    let _desktop = DESKTOP_TESTS
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let fixture = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(fixture.path());
    let first = fixture_window("Toolbar Stack A");
    let second = fixture_window("Toolbar Stack B");
    let mut profile = Profile::default();
    profile.settings.window_width = 760;
    profile.settings.window_height = 445;
    profile.settings.min_width = 195;
    profile.settings.min_height = 130;
    let workspace = profile.settings.current().id.clone();
    let first_name = profile.settings.current().name.clone();
    let tab = profile.settings.workspace_mut(&workspace).unwrap();
    tab.layout = "stack".into();
    profile.groups.panels = vec![
        saved(first.window, &workspace, 0),
        saved(second.window, &workspace, 1),
    ];
    for index in 1..=42 {
        profile
            .settings
            .new_workspace(format!("Overflow tab {index:02}"));
    }
    profile.settings.select_workspace(&workspace);
    let final_tab = profile.settings.workspaces.last().unwrap().id.clone();
    store.save(&profile).unwrap();

    let host = start(
        Command::new(env!("CARGO_BIN_EXE_windowdock"))
            .arg("--data-dir")
            .arg(store.path())
            .args(["--language", "en"]),
        "WindowDock",
    );
    assert!(
        wait_for(|| {
            owner(first.window) == host.window
                && owner(second.window) == host.window
                && visible(child(host.window, STACK))
        }),
        "the stack selector should be visible for the two attached windows"
    );
    assert!(control_text(host.window, STACK).ends_with(" · 2"));
    let first_header = child(host.window, FIRST_PANE);
    assert!(!first_header.is_null());
    click_tab(host.window, GRID);
    assert!(
        wait_for(|| {
            !visible(child(host.window, STACK))
                && visible(first.window)
                && visible(second.window)
                && store
                    .load()
                    .is_ok_and(|saved| saved.profile.settings.current().layout == "grid")
        }),
        "Grid should restore the complete layout"
    );
    assert_eq!(child(host.window, FIRST_PANE), first_header);
    for enabled in [true, false] {
        click_tab(host.window, MAGNET);
        assert!(wait_for(|| store.load().is_ok_and(|saved| saved
            .profile
            .settings
            .magnet
            == enabled)));
    }

    let first_tab = child(host.window, FIRST_TAB);
    let tab_bounds = bounds(first_tab);
    let screen = point_words(tab_bounds.left + 10, tab_bounds.top + 10);
    send(host.window, WM_MOUSEWHEEL, wheel_delta(-60), screen);
    assert_eq!(control_text(host.window, FIRST_TAB), first_name);
    send(host.window, WM_MOUSEWHEEL, wheel_delta(-60), screen);
    assert!(wait_for(
        || control_text(host.window, FIRST_TAB) == "Overflow tab 01"
    ));
    send(host.window, WM_MOUSEWHEEL, wheel_delta(-120 * 34), screen);
    assert!(wait_for(
        || control_text(host.window, FIRST_TAB) == "Overflow tab 35"
    ));
    assert_eq!(child(host.window, FIRST_TAB), first_tab);
    assert!(visible(first.window) && visible(second.window));
    assert!(wait_for(|| store.load().is_ok_and(|saved| saved
        .profile
        .settings
        .selected_workspace
        == workspace)));

    let renamed = title("Панель сеансов Ω");
    post(
        child(host.window, FIRST_TAB),
        WM_LBUTTONDBLCLK,
        0,
        point_words(10, 10),
    );
    let rename = dialog(host.window, "Rename tab", RENAME_FIELD);
    send(
        child(rename, RENAME_FIELD),
        WM_SETTEXT,
        0,
        renamed.as_ptr() as LPARAM,
    );
    post(rename, WM_COMMAND, IDOK as WPARAM, 0);
    assert!(wait_for(
        || control_text(host.window, FIRST_TAB) == "Панель сеансов Ω"
    ));
    assert!(wait_for(|| store.load().is_ok_and(|saved| {
        saved
            .profile
            .settings
            .workspaces
            .iter()
            .any(|tab| tab.name == "Панель сеансов Ω")
    })));

    post(
        child(host.window, FIRST_TAB),
        WM_KEYDOWN,
        VK_END as WPARAM,
        0,
    );
    assert!(wait_for(|| store.load().is_ok_and(|saved| saved
        .profile
        .settings
        .selected_workspace
        == final_tab)));

    post(host.window, WM_KEYDOWN, VK_F1 as WPARAM, 0);
    let help = dialog(host.window, "WindowDock", HELP_TEXT);
    assert!(
        control_text(help, HELP_TEXT)
            .starts_with(concat!("WindowDock ", env!("CARGO_PKG_VERSION")))
    );
    post(help, WM_COMMAND, IDOK as WPARAM, 0);
}

fn fixture_window(name: &str) -> App {
    let name = format!("{name} {}", new_id());
    start(
        Command::new(env::current_exe().unwrap())
            .args(["--ignored", "--exact", "fixture_window"])
            .env(TITLE_VARIABLE, &name),
        &name,
    )
}

fn child(window: HWND, id: i32) -> HWND {
    // SAFETY: looks up one of the Win32 controls owned by the test fixture.
    unsafe { GetDlgItem(window, id) }
}

fn send(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> usize {
    let mut result = 0;
    // SAFETY: the test targets only fixture windows. This timed send waits
    // while borrowed text or output buffers remain live in the caller.
    let sent = unsafe {
        SendMessageTimeoutW(
            window,
            message,
            wparam,
            lparam,
            SMTO_ABORTIFHUNG,
            3000,
            &mut result,
        )
    };
    assert_ne!(sent, 0);
    result
}

fn post(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) {
    // SAFETY: the asynchronous payloads are scalar and target only fixture windows.
    assert_ne!(unsafe { PostMessageW(window, message, wparam, lparam) }, 0);
}

fn control_text(window: HWND, id: i32) -> String {
    let control = child(window, id);
    if control.is_null() {
        return String::new();
    }
    let mut buffer = [0_u16; 2048];
    let length = send(
        control,
        WM_GETTEXT,
        buffer.len(),
        buffer.as_mut_ptr() as LPARAM,
    );
    String::from_utf16_lossy(&buffer[..length])
}

fn point_words(x: i32, y: i32) -> LPARAM {
    ((u32::from(y as i16 as u16) << 16) | u32::from(x as i16 as u16)) as LPARAM
}

fn wheel_delta(delta: i16) -> WPARAM {
    usize::from(delta as u16) << 16
}
