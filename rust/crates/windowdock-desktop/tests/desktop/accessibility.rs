use std::{env, process::Command};

use windowdock_l10n::Locale;
use windowdock_profile::{Profile, ProfileStore};
use windows::Win32::{
    Foundation::HWND,
    System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize,
    },
    UI::Accessibility::{
        CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationInvokePattern,
        UIA_ButtonControlTypeId, UIA_InvokePatternId,
    },
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetDlgItem, GetForegroundWindow, GetNextDlgTabItem, SetForegroundWindow,
};

use super::{
    App, TITLE_VARIABLE, capture::DESKTOP_TESTS, owner, saved, start, test_executable, visible,
    wait_for,
};

#[path = "accessibility/nvda.rs"]
mod nvda;

const TOOLBAR: [(i32, &str); 5] = [
    (1, "MainWindow.AddWindows"),
    (2, "MainWindow.CollectWindows"),
    (3, "WorkspaceSession.NewTab"),
    (4, "MainWindow.WindowDockMenu"),
    (5, "Workflow.AgentActivity"),
];
const FIRST_TAB: i32 = 100;
const FIRST_PANE_MENU: i32 = 3_000;
const WORKSPACE: &str = "Reader workspace";
const ATLAS: &str = "Atlas agent";
const BEACON: &str = "Beacon agent";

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
    let (_apartment, automation) = automation();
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

#[test]
fn workspace_buttons_support_uia_focus_and_tab_navigation() {
    let _desktop = DESKTOP_TESTS
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    exercise_workspace(focus_control);
}

#[test]
#[ignore = "requires verified NVDA on a disposable GitHub-hosted Windows runner"]
fn nvda_announces_workspace_controls() {
    let _desktop = DESKTOP_TESTS
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let mut reader = nvda::Reader::start();
    exercise_workspace(|automation, host, element, name| {
        let before = reader.transcript();
        focus_control(automation, host, element, name);
        reader.expect_announcement(&before, name);
    });
}

fn automation() -> (Apartment, IUIAutomation) {
    // SAFETY: this test thread owns no HWNDs and balances initialization when it exits.
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
        .ok()
        .unwrap();
    let apartment = Apartment;
    // SAFETY: the registered Microsoft UI Automation client is scoped to this apartment.
    let automation =
        unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }.unwrap();
    (apartment, automation)
}

fn exercise_workspace(mut focus: impl FnMut(&IUIAutomation, &App, &IUIAutomationElement, &str)) {
    let (_apartment, automation) = automation();
    let scratch = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(scratch.path());
    let first = fixture(ATLAS);
    let second = fixture(BEACON);
    let mut profile = Profile::default();
    profile.settings.window_width = 940;
    profile.settings.window_height = 500;
    let workspace = profile.settings.current().id.clone();
    profile.settings.workspace_mut(&workspace).unwrap().name = WORKSPACE.into();
    profile.groups.panels = vec![
        saved(first.window, &workspace, 0),
        saved(second.window, &workspace, 1),
    ];
    store.save(&profile).unwrap();
    let host = start(
        Command::new(test_executable())
            .arg("--data-dir")
            .arg(store.path())
            .args(["--language", "en"]),
        "WindowDock",
    );
    let restored = || {
        owner(first.window) == host.window
            && owner(second.window) == host.window
            && visible(first.window)
            && visible(second.window)
            && pane_menu_tab_stops(&host)
    };
    assert!(
        wait_for(restored),
        "both fixture panels must be visible and keyboard reachable"
    );

    let atlas = "Window actions, Atlas agent";
    let menu = button(&automation, &host, FIRST_PANE_MENU, atlas);
    focus(&automation, &host, &menu, atlas);
    let new_tab = Locale::from_name("en").get("WorkspaceSession.NewTab");
    let new_tab_button = button(&automation, &host, 3, new_tab);
    focus(&automation, &host, &new_tab_button, new_tab);
    invoke(&new_tab_button);
    assert!(
        wait_for(|| !visible(first.window)
            && !visible(second.window)
            && store.load().is_ok_and(|saved| {
                let settings = saved.profile.settings;
                settings.workspaces.len() == 2 && settings.selected_workspace != workspace
            })),
        "UIA Invoke should select a new workspace and hide both previous windows"
    );

    let original_tab = button(&automation, &host, FIRST_TAB, WORKSPACE);
    focus(&automation, &host, &original_tab, WORKSPACE);
    invoke(&original_tab);
    assert!(
        wait_for(|| restored()
            && store
                .load()
                .is_ok_and(|saved| saved.profile.settings.selected_workspace == workspace)),
        "invoking the original workspace must show its two windows again"
    );

    let beacon = "Window actions, Beacon agent";
    let menu = button(&automation, &host, FIRST_PANE_MENU + 1, beacon);
    focus(&automation, &host, &menu, beacon);
}

fn fixture(caption: &str) -> App {
    start(
        Command::new(env::current_exe().unwrap())
            .args(["--ignored", "--exact", "fixture_window"])
            .env(TITLE_VARIABLE, caption),
        caption,
    )
}

fn pane_menu_tab_stops(host: &App) -> bool {
    let order = tab_order(host.window);
    (FIRST_PANE_MENU..=FIRST_PANE_MENU + 1).all(|id| {
        // SAFETY: both command IDs refer to the test host's controls.
        let child = unsafe { GetDlgItem(host.window, id) };
        order.contains(&child)
    })
}

fn button(automation: &IUIAutomation, host: &App, id: i32, name: &str) -> IUIAutomationElement {
    // SAFETY: the button is a child of the host launched for this test.
    let hwnd = unsafe { GetDlgItem(host.window, id) };
    // SAFETY: the UIA client and its element stay on their initialized test thread.
    let element = unsafe { automation.ElementFromHandle(HWND(hwnd)) }.expect(name);
    // SAFETY: all queried properties are read from the same fixture-owned UIA element.
    unsafe {
        assert_eq!(
            element.CurrentProcessId().unwrap() as u32,
            host.process.id()
        );
        assert_eq!(
            element.CurrentControlType().unwrap(),
            UIA_ButtonControlTypeId
        );
        assert_eq!(element.CurrentName().unwrap().to_string(), name);
        assert!(
            element.CurrentIsKeyboardFocusable().unwrap().as_bool(),
            "{name}"
        );
    }
    element
}

fn focus_control(
    automation: &IUIAutomation,
    host: &App,
    element: &IUIAutomationElement,
    name: &str,
) {
    // SAFETY: request ordinary foreground activation for the test-owned WindowDock instance.
    unsafe { SetForegroundWindow(host.window) };
    assert!(
        wait_for(|| {
            // SAFETY: querying the foreground window does not change window state.
            unsafe { GetForegroundWindow() == host.window }
        }),
        "WindowDock must be foreground before focusing {name}"
    );
    // SAFETY: this asks UI Automation to focus the verified fixture button.
    unsafe { element.SetFocus() }.expect(name);
    assert!(
        wait_for(|| {
            // SAFETY: these UIA objects remain on the same COM thread.
            unsafe {
                GetForegroundWindow() == host.window
                    && automation.GetFocusedElement().is_ok_and(|focused| {
                        automation
                            .CompareElements(element, &focused)
                            .is_ok_and(|equal| equal.as_bool())
                    })
            }
        }),
        "UI Automation focus should identify {name} in the active WindowDock window"
    );
}

fn invoke(element: &IUIAutomationElement) {
    // SAFETY: this only invokes a verified fixture button from its initialized COM test thread.
    unsafe {
        let action: IUIAutomationInvokePattern =
            element.GetCurrentPatternAs(UIA_InvokePatternId).unwrap();
        action.Invoke().unwrap();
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
