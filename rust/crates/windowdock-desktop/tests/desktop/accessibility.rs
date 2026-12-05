use std::process::Command;

use windowdock_l10n::Locale;
use windowdock_profile::{Profile, ProfileStore};
use windows::Win32::{
    Foundation::HWND,
    System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize,
    },
    UI::Accessibility::{CUIAutomation, IUIAutomation, UIA_ButtonControlTypeId},
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetDlgItem, GetNextDlgTabItem};

use super::{capture::DESKTOP_TESTS, start, test_executable, wait_for};

const TOOLBAR: [(i32, &str); 5] = [
    (1, "MainWindow.AddWindows"),
    (2, "MainWindow.CollectWindows"),
    (3, "WorkspaceSession.NewTab"),
    (4, "MainWindow.WindowDockMenu"),
    (5, "Workflow.AgentActivity"),
];

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: this test is still on the thread that initialized COM.
        unsafe { CoUninitialize() };
    }
}

#[test]
fn localized_toolbar_exposes_named_buttons_and_tab_stops() {
    let _desktop = DESKTOP_TESTS
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    // SAFETY: this test thread owns no HWNDs and balances initialization when it exits.
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
        .ok()
        .unwrap();
    let _apartment = Apartment;
    // SAFETY: the registered Microsoft UI Automation client is scoped to this apartment.
    let automation: IUIAutomation =
        unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }.unwrap();
    let scratch = tempfile::tempdir().unwrap();
    for language in Locale::languages() {
        let locale = Locale::from_name(language);
        let store = ProfileStore::new(scratch.path().join(language));
        let mut profile = Profile::default();
        profile.settings.window_width = 520;
        profile.settings.window_height = 310;
        store.save(&profile).unwrap();
        let host = start(
            Command::new(test_executable())
                .arg("--data-dir")
                .arg(store.path())
                .args(["--language", language]),
            "WindowDock",
        );

        // The host can become visible before its first layout has shown every toolbar control.
        assert!(
            wait_for(|| {
                let order = tab_order(host.window);
                TOOLBAR.iter().all(|&(id, _)| {
                    // SAFETY: this only queries controls on the test-owned app.
                    let button = unsafe { GetDlgItem(host.window, id) };
                    order.contains(&button)
                })
            }),
            "{language}: the toolbar did not become keyboard reachable"
        );
        for (id, key) in TOOLBAR {
            // SAFETY: the handles are looked up only on the app launched by this test.
            let button = unsafe { GetDlgItem(host.window, id) };
            // SAFETY: the COM client and returned element stay on their initialized test thread.
            let element = unsafe { automation.ElementFromHandle(HWND(button)) }.unwrap();
            // SAFETY: the element describes a control of our test fixture.
            unsafe {
                assert_eq!(
                    element.CurrentProcessId().unwrap() as u32,
                    host.process.id()
                );
                assert_eq!(
                    element.CurrentControlType().unwrap(),
                    UIA_ButtonControlTypeId
                );
                assert_eq!(
                    element.CurrentName().unwrap().to_string(),
                    locale.get(key),
                    "{language}: {key}"
                );
            }
        }
    }
}

fn tab_order(
    window: windows_sys::Win32::Foundation::HWND,
) -> Vec<windows_sys::Win32::Foundation::HWND> {
    let mut order = Vec::new();
    let mut previous = std::ptr::null_mut();
    loop {
        // SAFETY: this queries the test-owned window's tab order without moving focus.
        let current = unsafe { GetNextDlgTabItem(window, previous, 0) };
        if current.is_null() || order.contains(&current) {
            return order;
        }
        order.push(current);
        previous = current;
    }
}
