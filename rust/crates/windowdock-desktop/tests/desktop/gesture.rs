use std::{process::Command, ptr::null_mut};

use windowdock_layout::SplitArea;
use windowdock_profile::{Profile, ProfileStore};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, POINT, WPARAM},
        Graphics::Gdi::ScreenToClient,
        System::SystemServices::MK_CONTROL,
        UI::{Input::KeyboardAndMouse::VK_ESCAPE, WindowsAndMessaging::*},
    },
    core::w,
};

use super::{
    TITLE_VARIABLE, bounds, capture::DESKTOP_TESTS, new_id, owner, saved, start, test_executable,
    visible, wait_for,
};

fn point(x: i32, y: i32) -> LPARAM {
    ((y as u16 as usize) << 16 | x as u16 as usize) as LPARAM
}

fn child(host: HWND, id: i32) -> HWND {
    // SAFETY: The query reads the control of a fixture-owned host.
    let child = unsafe { GetDlgItem(host, id) };
    assert!(!child.is_null(), "missing fixture control {id}");
    child
}

fn send_pointer(window: HWND, message: u32, flags: WPARAM, position: LPARAM) {
    // SAFETY: Input is posted only to a child or parent HWND owned by our fixture app.
    let posted = unsafe { PostMessageW(window, message, flags, position) };
    assert_ne!(posted, 0);
}

fn move_to(host: HWND, target: HWND) -> LPARAM {
    let target = bounds(target);
    let position = in_host(
        host,
        POINT {
            x: (target.left + target.right) / 2,
            y: (target.top + target.bottom) / 2,
        },
    );
    send_pointer(host, WM_MOUSEMOVE, 1, position);
    position
}

fn in_host(host: HWND, mut screen: POINT) -> LPARAM {
    // SAFETY: The HWND is claimed by this test; the local point is writable.
    let converted = unsafe { ScreenToClient(host, &mut screen) };
    assert_ne!(converted, 0);
    point(screen.x, screen.y)
}

fn preview_open(host: HWND) -> bool {
    // SAFETY: This reads the owner of the uniquely named preview window.
    let window = unsafe { FindWindowW(w!("WindowDock.Rust.DragPreview"), null_mut()) };
    !window.is_null() && owner(window) == host && visible(window)
}

#[test]
fn drag_swaps_panes_and_moves_a_selection_into_the_first_free_slots() {
    let _desktop = DESKTOP_TESTS
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let working = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(working.path().join("drag-profile"));
    let mut profile = Profile::default();
    profile.settings.min_width = 180;
    profile.settings.min_height = 130;
    profile.settings.window_width = 1180;
    profile.settings.window_height = 650;
    profile.settings.theme_id = "graphite".into();
    let first_tab = profile.settings.current().id.clone();
    let other = profile.settings.new_workspace("Drag destination");
    other.capacity = 3;
    let other_tab = other.id.clone();
    let fixture = |name| {
        let name = format!("Fixture Drag {name} {}", new_id());
        start(
            Command::new(std::env::current_exe().unwrap())
                .args(["--ignored", "--exact", "fixture_window"])
                .env(TITLE_VARIABLE, &name),
            &name,
        )
    };
    let left = fixture("left");
    let right = fixture("right");
    let occupied = fixture("occupied");
    let left_role = saved(left.window, &first_tab, 0);
    let right_role = saved(right.window, &first_tab, 1);
    let occupied_role = saved(occupied.window, &other_tab, 1);
    let left_id = left_role.id.clone();
    let right_id = right_role.id.clone();
    let occupied_id = occupied_role.id.clone();
    let target_layout = SplitArea::from_panels(std::slice::from_ref(&occupied_id)).unwrap();
    let tab = profile.settings.workspace_mut(&other_tab).unwrap();
    tab.layout = "custom".into();
    tab.set_split_area(Some(&target_layout)).unwrap();
    profile.groups.panels = vec![left_role, right_role, occupied_role];
    store.save(&profile).unwrap();
    let host = start(
        Command::new(test_executable())
            .arg("--data-dir")
            .arg(store.path())
            .args(["--language", "en"]),
        "WindowDock",
    );
    assert!(
        wait_for(|| {
            owner(left.window) == host.window
                && owner(right.window) == host.window
                && visible(left.window)
                && visible(right.window)
                && bounds(left.window).left != bounds(right.window).left
        }),
        "the fixture panes did not reach their initial grid positions"
    );
    let previous = [bounds(left.window), bounds(right.window)];
    let first = child(host.window, 1000);
    let second = child(host.window, 1001);

    send_pointer(first, WM_LBUTTONDOWN, 1, point(8, 8));
    move_to(host.window, second);
    assert!(
        wait_for(|| preview_open(host.window)),
        "drag preview did not open"
    );
    send_pointer(first, WM_KEYDOWN, VK_ESCAPE as WPARAM, 0);
    assert!(
        wait_for(|| !preview_open(host.window)),
        "Escape did not dismiss preview"
    );
    assert_eq!(bounds(left.window).left, previous[0].left);
    assert_eq!(bounds(right.window).left, previous[1].left);

    send_pointer(first, WM_LBUTTONDOWN, 1, point(8, 8));
    let finish = move_to(host.window, second);
    assert!(wait_for(|| preview_open(host.window)));
    send_pointer(host.window, WM_LBUTTONUP, 0, finish);
    assert!(
        wait_for(|| bounds(left.window).left == previous[1].left
            && bounds(right.window).left == previous[0].left
            && !preview_open(host.window)),
        "the two panes did not swap native positions"
    );

    let first = child(host.window, 1000);
    let second = child(host.window, 1001);
    send_pointer(first, WM_LBUTTONDOWN, MK_CONTROL as WPARAM, point(8, 8));
    let first_bounds = bounds(first);
    let click = in_host(
        host.window,
        POINT {
            x: first_bounds.left + 8,
            y: first_bounds.top + 8,
        },
    );
    send_pointer(host.window, WM_LBUTTONUP, MK_CONTROL as WPARAM, click);
    send_pointer(second, WM_LBUTTONDOWN, MK_CONTROL as WPARAM, point(8, 8));
    let finish = move_to(host.window, child(host.window, 101));
    assert!(wait_for(|| preview_open(host.window)));
    send_pointer(host.window, WM_LBUTTONUP, 0, finish);
    assert!(
        wait_for(|| visible(occupied.window)
            && visible(left.window)
            && visible(right.window)
            && !preview_open(host.window)),
        "the selection was not shown in the destination tab"
    );
    drop(host);

    let restored = store.load().unwrap().profile;
    assert_eq!(restored.settings.selected_workspace, other_tab);
    for (id, slot) in [(right_id, 0), (occupied_id, 1), (left_id, 2)] {
        let panel = restored
            .groups
            .panels
            .iter()
            .find(|panel| panel.id == id)
            .unwrap();
        assert_eq!(
            (panel.workspace_id.as_str(), panel.order),
            (other_tab.as_str(), slot)
        );
    }
}
