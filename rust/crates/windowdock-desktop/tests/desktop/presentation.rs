use std::{env, process::Command, ptr::null_mut};

use windowdock_profile::{Profile, ProfileStore, SurfaceStyle};
use windowdock_windows::{WindowHandle, current_desktop_for, enumerate_windows, monitors};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, POINT},
    UI::WindowsAndMessaging::*,
};

use super::{
    App, TITLE_VARIABLE, WHEEL_MARKER, bounds, capture::DESKTOP_TESTS, click_tab, new_id, owner,
    saved, start, visible, wait_for,
};

fn fixture(caption: &str) -> App {
    start(
        Command::new(env::current_exe().unwrap())
            .args(["--ignored", "--exact", "fixture_window"])
            .env(TITLE_VARIABLE, caption),
        caption,
    )
}

fn start_host(profile: &ProfileStore) -> App {
    start(
        Command::new(super::test_executable())
            .arg("--data-dir")
            .arg(profile.path())
            .args(["--language", "en"]),
        "WindowDock",
    )
}

fn detached_window(host: &App, caption: &str) -> HWND {
    enumerate_windows(false)
        .unwrap()
        .into_iter()
        .find(|window| {
            window.process_id == host.process.id()
                && window.class_name == "WindowDock.Rust.Workspace"
                && window.title == caption
        })
        .map_or(null_mut(), |window| window.handle.0 as HWND)
}

fn geometry(window: HWND) -> (i32, i32, i32, i32) {
    let bounds = bounds(window);
    (bounds.left, bounds.top, bounds.right, bounds.bottom)
}

fn styles(window: HWND) -> (isize, isize) {
    // SAFETY: These synchronous reads query state of the fixture-owned HWND.
    unsafe {
        (
            GetWindowLongPtrW(window, GWL_STYLE),
            GetWindowLongPtrW(window, GWL_EXSTYLE),
        )
    }
}

fn opacity(window: HWND) -> Option<u8> {
    let (mut alpha, mut flags) = (0, 0);
    // SAFETY: Both outputs are writable for this synchronous query on the fixture.
    let result = unsafe { GetLayeredWindowAttributes(window, null_mut(), &mut alpha, &mut flags) };
    (result != 0 && flags & LWA_ALPHA != 0).then_some(alpha)
}

fn pane_point(window: HWND) -> Option<POINT> {
    let bounds = bounds(window);
    for row in 1..5 {
        for column in 1..5 {
            let point = POINT {
                x: bounds.left + (bounds.right - bounds.left) * column / 5,
                y: bounds.top + (bounds.bottom - bounds.top) * row / 5,
            };
            // SAFETY: Read only. An unrelated foreground app must not become
            // a wheel target just because it covers some of this fixture's area.
            if unsafe { GetAncestor(WindowFromPoint(point), GA_ROOT) } == window {
                return Some(point);
            }
        }
    }
    None
}

#[test]
fn detached_workspace_moves_scrolls_and_returns_live_native_windows() {
    let _desktop = DESKTOP_TESTS
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let scratch = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(scratch.path().join("presentation"));
    let first = fixture(&format!("Detached native A {}", new_id()));
    let second = fixture(&format!("Detached native B {}", new_id()));
    let original_owners = [owner(first.window), owner(second.window)];
    let original_bounds = [geometry(first.window), geometry(second.window)];
    let original_styles = [styles(first.window), styles(second.window)];
    let mut profile = Profile::default();
    profile.settings.min_width = 250;
    profile.settings.min_height = 175;
    profile.settings.hover_scroll = true;
    profile.settings.theme_id = "graphite".into();
    profile.settings.window_style = Some(SurfaceStyle {
        opacity: Some(87),
        ..SurfaceStyle::default()
    });
    let screen = monitors()
        .unwrap()
        .into_iter()
        .find(|monitor| monitor.primary)
        .unwrap();
    let tab = profile.settings.new_workspace("Fixture detached");
    tab.presentation_display = Some(screen.device);
    let desktop = current_desktop_for(WindowHandle(first.window as isize));
    tab.virtual_desktop = desktop.map(|desktop| desktop.to_string());
    tab.columns = 2;
    let tab = tab.id.clone();
    profile.groups.panels = vec![saved(first.window, &tab, 0), saved(second.window, &tab, 1)];
    store.save(&profile).unwrap();
    let host = start_host(&store);
    let mut detached = null_mut();
    assert!(
        wait_for(|| {
            detached = detached_window(&host, "Fixture detached · WindowDock");
            !detached.is_null()
                && owner(first.window) == detached
                && owner(second.window) == detached
                && visible(first.window)
                && visible(second.window)
        }),
        "saved detached tab should own its own live windows on startup"
    );
    assert!(owner(detached).is_null());
    assert_eq!(opacity(first.window), Some(222));
    assert_eq!(opacity(second.window), Some(222));
    if let Some(desktop) = desktop {
        assert!(wait_for(|| current_desktop_for(WindowHandle(
            detached as isize
        )) == Some(desktop)));
        eprintln!("Verified the real Windows virtual desktop binding.");
    } else {
        eprintln!("The shell did not report a virtual desktop for the fixture.");
    }

    // SAFETY: Change only this test's main host show state. The separate host should stay open.
    unsafe { PostMessageW(host.window, WM_SYSCOMMAND, SC_MINIMIZE as usize, 0) };
    // SAFETY: Queries the isolated main window's minimized state without changing it.
    assert!(wait_for(|| unsafe { IsIconic(host.window) != 0 }));
    assert!(visible(first.window) && visible(second.window));
    let placement = bounds(first.window);
    let second_placement = bounds(second.window);
    assert!(second_placement.left > placement.left);
    let previous = bounds(detached);
    // SAFETY: Position our test host without activating it. The native panes must follow.
    unsafe {
        SetWindowPos(
            detached,
            HWND_TOPMOST,
            previous.left + 21,
            previous.top + 17,
            0,
            0,
            SWP_NOACTIVATE | SWP_NOSIZE | SWP_ASYNCWINDOWPOS,
        );
    }
    assert!(wait_for(|| bounds(first.window).left
        == placement.left + 21
        && bounds(first.window).top == placement.top + 17));

    // SAFETY: Activates only the isolated test host and reads the foreground state.
    let active = unsafe {
        SetForegroundWindow(detached);
        GetForegroundWindow()
    };
    let target = if active == first.window {
        second.window
    } else {
        first.window
    };
    // SAFETY: Bring only the wheel fixture above other apps that might cover it.
    // Its z-order and extended styles are checked again after releasing the dock.
    let raised = unsafe {
        SetWindowPos(
            target,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS,
        )
    };
    assert_ne!(raised, 0);
    let mut hit = None;
    assert!(
        wait_for(|| {
            hit = pane_point(target);
            hit.is_some()
        }),
        "the inactive fixture did not become a visible pointer target"
    );
    let hit = hit.unwrap();
    let point = (hit.x as u16 as usize | ((hit.y as u16 as usize) << 16)) as LPARAM;
    // SAFETY: Sends only scalar wheel parameters to the fixture's detached HWND.
    unsafe { PostMessageW(detached, WM_MOUSEWHEEL, 120 << 16, point) };
    assert!(
        wait_for(|| {
            // SAFETY: The property is a scalar test marker installed only by our fixture window.
            unsafe { GetPropW(target, WHEEL_MARKER) as usize == (120 << 16) }
        }),
        "hover wheel did not reach the foreign HWND in the detached host at {point:#x}"
    );
    // SAFETY: Reads the live foreground after forwarding wheel input to the test pane.
    assert_eq!(unsafe { GetForegroundWindow() }, active);

    click_tab(detached, 2);
    assert!(
        wait_for(|| {
            // SAFETY: The HWND is a scalar identifier recorded from this test's app.
            (unsafe { IsWindow(detached) == 0 })
                && owner(first.window) == host.window
                && owner(second.window) == host.window
        }),
        "returning the tab must reparent its panes before destroying the detached HWND"
    );
    assert!(wait_for(|| store.load().is_ok_and(|saved| {
        saved
            .profile
            .settings
            .workspace(&tab)
            .is_some_and(|tab| tab.presentation_display.is_none())
    })));
    drop(host);
    assert_eq!([owner(first.window), owner(second.window)], original_owners);
    assert_eq!(
        [geometry(first.window), geometry(second.window)],
        original_bounds
    );
    assert_eq!(
        [styles(first.window), styles(second.window)],
        original_styles
    );

    store.save(&profile).unwrap();
    let mut restarted = start_host(&store);
    assert!(
        wait_for(|| {
            let detached = detached_window(&restarted, "Fixture detached · WindowDock");
            !detached.is_null()
                && owner(first.window) == detached
                && owner(second.window) == detached
                && visible(first.window)
                && visible(second.window)
        }),
        "the restarted workspace did not reattach before the crash test"
    );
    // Kill only our isolated test process. Its separate crash guardian must
    // recover both panes even though their owner was not the main HWND.
    restarted.process.kill().unwrap();
    restarted.process.wait().unwrap();
    assert!(
        wait_for(|| {
            [owner(first.window), owner(second.window)] == original_owners
                && visible(first.window)
                && visible(second.window)
                && [geometry(first.window), geometry(second.window)] == original_bounds
                && [styles(first.window), styles(second.window)] == original_styles
        }),
        "guardian did not restore the original state of both detached panes"
    );
}

#[test]
fn remembers_main_frame_for_the_current_display_configuration() {
    let _desktop = DESKTOP_TESTS
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let scratch = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(scratch.path().join("geometry"));
    let display = monitors()
        .unwrap()
        .into_iter()
        .find(|monitor| monitor.primary)
        .unwrap();
    let area = display.work_area;
    let (x, y) = (area.x + 30, area.y + 35);
    let (width, height) = ((area.width - 30).min(860), (area.height - 35).min(510));
    let target = (x, y, x + width, y + height);
    let host = start_host(&store);
    // SAFETY: Move only the main HWND in this isolated test profile.
    let moved = unsafe {
        SetWindowPos(
            host.window,
            null_mut(),
            x,
            y,
            width,
            height,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
        )
    };
    assert_ne!(moved, 0);
    assert!(wait_for(|| geometry(host.window) == target));
    drop(host);
    let saved = store.load().unwrap().profile.settings;
    assert!(saved.active_display_layout.is_some());
    assert_eq!(saved.read_display_layouts().len(), 1);
    assert_eq!(
        saved.display_placements[0]["Display"],
        display.placement_key()
    );
    let reopened = start_host(&store);
    assert!(wait_for(|| geometry(reopened.window) == target));
}
