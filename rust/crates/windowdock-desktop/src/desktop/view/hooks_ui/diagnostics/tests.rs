use std::{
    env, fs,
    ptr::{null, null_mut},
    thread,
    time::{Duration, Instant},
};

use windowdock_agent::{AgentSignal, Status, send_signal, session_key};
use windowdock_hook_setup::HookAction;
use windowdock_l10n::Locale;
use windowdock_profile::{Profile, ProfileStore, SavedPanel};
use windowdock_windows::WindowHandle;
use windows_sys::{Win32::UI::WindowsAndMessaging::*, core::w};

use super::*;
use crate::desktop::{agents::store_binding, session::Session};

struct TestWindow(HWND);

impl Drop for TestWindow {
    fn drop(&mut self) {
        // SAFETY: this test-owned HWND is destroyed on its creating thread.
        unsafe {
            DestroyWindow(self.0);
        }
    }
}

#[test]
fn fresh_profile_can_toggle_remembering_and_wait_for_a_live_hook() {
    let scratch = tempfile::tempdir().unwrap();
    let project = scratch.path().join("Project");
    fs::create_dir(&project).unwrap();
    let store = ProfileStore::new(scratch.path().join("Profile"));
    let mut profile = Profile::default();
    // The test window is hidden and does not receive actual desktop input.
    profile.settings.hover_scroll = false;
    let role = SavedPanel {
        id: new_id(),
        workspace_id: profile.settings.current().id.clone(),
        ..SavedPanel::default()
    };
    let id = role.id.clone();
    profile.groups.panels.push(role);
    store.save(&profile).unwrap();
    let exe = env::current_exe().unwrap();
    let provider = Provider::Claude;
    let setup = HookSetup::new(&project, &exe, store.path()).unwrap();
    setup.apply(&[provider], HookAction::Install).unwrap();
    let directory = project.to_str().unwrap();
    let provider_session = "12345678-9abc-4def-9123-456789abcdef";
    let signal = AgentSignal {
        status: Status::Clear,
        provider: Some(provider),
        session_key: Some(session_key(provider, provider_session)),
        directory: Some(directory.to_owned()),
        conversation_id: Some(provider_session.to_owned()),
        event_utc_ticks: current_ticks(),
        ..AgentSignal::default()
    };
    let worker_project = project.clone();
    let worker_store = store.clone();
    let worker_signal = signal.clone();
    let worker = thread::spawn(move || {
        // SAFETY: creates a hidden native fixture owned by this UI thread.
        let host = TestWindow(unsafe {
            CreateWindowExW(
                0,
                w!("Static"),
                w!("WindowDock diagnostics fixture"),
                WS_POPUP,
                0,
                0,
                600,
                440,
                null_mut(),
                null_mut(),
                null_mut(),
                null(),
            )
        });
        assert!(!host.0.is_null());
        let session = Session::open(WindowHandle(host.0 as _), worker_store).unwrap();
        let mut desktop = Desktop::new(host.0, session, Locale::from_name("en")).unwrap();
        assert!(!desktop.session.profile.settings.remember_agent_sessions);
        desktop.remember_agent_conversations(true).unwrap();
        store_binding(&mut desktop.session, &id, &worker_signal, true);
        desktop.session.save().unwrap();
        assert!(
            !desktop.session.profile.groups.panels[0]
                .agent_sessions
                .is_empty()
        );
        desktop
            .session
            .record(desktop.session.checkpoint("Fixture"));
        desktop.remember_agent_conversations(false).unwrap();
        desktop.session.undo().unwrap();
        assert!(
            desktop.session.profile.groups.panels[0]
                .agent_sessions
                .is_empty()
        );
        assert!(
            !desktop.session.profile.groups.panels[0]
                .hook_sessions
                .is_empty()
        );

        desktop
            .hook_test_dialog(host.0, &setup, &worker_project, provider, Some(&id))
            .unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            desktop.update_agent_events();
            let test = desktop.agents.as_ref().unwrap().hook_test.as_ref().unwrap();
            if test.received {
                assert!(test.state == TestState::NoPanel);
                assert!(desktop.status.contains("Could not match an open panel"));
                break;
            }
            assert!(
                Instant::now() < until,
                "live agent event did not reach diagnostics"
            );
            thread::sleep(Duration::from_millis(15));
        }
    });

    let title = wide("Test integration · Claude Code");
    let until = Instant::now() + Duration::from_secs(5);
    let mut dialog: HWND = null_mut();
    while dialog.is_null() {
        // SAFETY: the title is terminated. Wait only for our process's own modal dialog.
        unsafe {
            let candidate = FindWindowW(w!("#32770"), title.as_ptr());
            let mut pid = 0;
            if !candidate.is_null()
                && GetWindowThreadProcessId(candidate, &mut pid) != 0
                && pid == std::process::id()
                && !GetDlgItem(candidate, i32::from(WAIT_EVENT)).is_null()
            {
                dialog = candidate;
            }
        }
        assert!(
            Instant::now() < until && !worker.is_finished(),
            "hook dialog did not open"
        );
        thread::sleep(Duration::from_millis(15));
    }
    // SAFETY: the target is our own diag modal. No system input or clipboard is changed.
    unsafe {
        SendMessageW(dialog, WM_COMMAND, usize::from(WAIT_EVENT), 0);
    }
    thread::sleep(Duration::from_millis(50));
    let mut live = signal;
    live.event_utc_ticks = current_ticks();
    let delivered = send_signal(exe.parent().unwrap(), store.path(), &live).unwrap();
    assert!(!delivered, "the live event should report no matched panel");
    worker.join().unwrap();
    let after = store.load().unwrap().profile;
    assert!(!after.settings.remember_agent_sessions);
    assert!(after.groups.panels[0].agent_sessions.is_empty());
    assert!(!after.groups.panels[0].hook_sessions.is_empty());
}
