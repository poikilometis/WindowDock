use std::{env, fs, process::Command};

use windowdock_agent::{
    AgentSignal, Inbox, InboxContext, InboxMode, Provider, SavedAgentSession, Status,
    current_ticks, send_signal, session_key,
};
use windowdock_profile::{Profile, ProfileStore};
use windowdock_projects::{ProjectCommand, ProjectProfile, write_projects};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::{Input::KeyboardAndMouse::IsWindowEnabled, WindowsAndMessaging::*},
};

use super::{
    App, TITLE_VARIABLE, agent_card,
    capture::{DESKTOP_TESTS, dialog},
    click_tab, new_id, owner, saved, start, wait_for,
};

fn fixture(caption: &str) -> App {
    start(
        Command::new(env::current_exe().unwrap())
            .args(["--ignored", "--exact", "fixture_window"])
            .env(TITLE_VARIABLE, caption),
        caption,
    )
}

fn status_text(dialog: HWND) -> String {
    let mut buffer = vec![0_u16; 512];
    // SAFETY: this reads the status label of the test-owned recovery dialog.
    let length = unsafe {
        SendDlgItemMessageW(
            dialog,
            309,
            WM_GETTEXT,
            buffer.len(),
            buffer.as_mut_ptr() as LPARAM,
        )
    };
    let length = usize::try_from(length)
        .unwrap_or_default()
        .min(buffer.len());
    String::from_utf16_lossy(&buffer[..length])
}

#[test]
fn a_running_project_role_recovers_only_the_verified_conversation() {
    let _desktop = DESKTOP_TESTS
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let scratch = tempfile::tempdir().unwrap();
    let folder = scratch.path().join("Fixture working directory");
    fs::create_dir(&folder).unwrap();
    let store = ProfileStore::new(scratch.path().join("recovery-profile"));
    let display = super::test_executable();
    let install = display.parent().unwrap();
    let resume_window = fixture(&format!("Saved conversation {}", new_id()));
    let sibling_window = fixture(&format!("Reusable project window {}", new_id()));
    let original_owners = [owner(resume_window.window), owner(sibling_window.window)];

    let mut profile = Profile::default();
    profile.settings.remember_agent_sessions = true;
    let workspace = profile.settings.current().id.clone();
    let mut remembered = saved(resume_window.window, &workspace, 0);
    let reusable = saved(sibling_window.window, &workspace, 1);
    let resume = ProjectCommand {
        name: "Saved session launcher".into(),
        executable: env::current_exe().unwrap().to_string_lossy().into(),
        directory: folder.to_string_lossy().into(),
        ..ProjectCommand::new()
    };
    let reuse = ProjectCommand {
        name: "Reuse docked panel".into(),
        executable: folder
            .join("intentionally-absent.exe")
            .to_string_lossy()
            .into(),
        reuse_process: reusable.process_name.clone(),
        reuse_title: reusable.title.clone(),
        ..ProjectCommand::new()
    };
    let project = ProjectProfile {
        name: "Recovery fixture project".into(),
        restore_on_startup: true,
        commands: vec![resume.clone(), reuse.clone()],
        ..ProjectProfile::new(&workspace)
    };

    let expected = "ses_windowdock_resume_fixture";
    let wrong = "ses_windowdock_wrong_fixture";
    let key = session_key(Provider::OpenCode, expected);
    let launch = new_id();
    remembered.hook_sessions.push(key.clone());
    remembered.agent_id = Some(launch.clone());
    remembered.project_id = Some(project.id.clone());
    remembered.command_id = Some(resume.id.clone());
    remembered.agent_sessions.push(
        serde_json::to_value(SavedAgentSession {
            provider: Provider::OpenCode,
            id: expected.into(),
            key: key.clone(),
            directory: folder.to_string_lossy().into(),
            created_utc_ticks: 0,
        })
        .unwrap(),
    );
    let previous = remembered.id.clone();
    let reused = reusable.id.clone();
    profile.groups.panels = vec![remembered, reusable];
    write_projects(&mut profile, std::slice::from_ref(&project)).unwrap();
    store.save(&profile).unwrap();
    let signal = |conversation: &str, status, created_utc_ticks| AgentSignal {
        agent_id: Some(launch.clone()),
        status,
        provider: Some(Provider::OpenCode),
        session_key: Some(session_key(Provider::OpenCode, conversation)),
        directory: Some(folder.to_string_lossy().into()),
        conversation_id: Some(conversation.into()),
        conversation_created_utc_ticks: created_utc_ticks,
        event_utc_ticks: current_ticks(),
        ..AgentSignal::default()
    };
    let mut inbox = Inbox::open(store.path(), current_ticks()).unwrap();
    let event = inbox
        .record(
            &key,
            &signal(expected, Status::Waiting, 0),
            InboxContext {
                panel_id: Some(&previous),
                ..InboxContext::default()
            },
            current_ticks(),
            InboxMode::Live,
        )
        .unwrap();
    inbox.flush().unwrap();

    let host = start(
        Command::new(&display)
            .arg("--data-dir")
            .arg(store.path())
            .args(["--language", "en"]),
        "WindowDock",
    );
    assert!(
        wait_for(|| {
            owner(resume_window.window) == host.window
                && owner(sibling_window.window) == host.window
                && store.load().is_ok_and(|loaded| {
                    loaded.profile.groups.panels.iter().any(|panel| {
                        panel.id == reused
                            && panel.project_id.as_ref() == Some(&project.id)
                            && panel.command_id.as_ref() == Some(&reuse.id)
                            && panel.handle == sibling_window.window as i64
                    })
                })
        }),
        "startup should attach both fixtures and reuse the docked role"
    );

    assert!(send_signal(install, store.path(), &signal(wrong, Status::Working, 0)).unwrap());
    click_tab(host.window, 5);
    let card = agent_card(host.window);
    assert!(!card.is_null());
    // SAFETY: the button is owned by this test's inbox popup.
    assert!(wait_for(|| unsafe {
        IsWindowEnabled(GetDlgItem(card, 12)) != 0
    }));
    click_tab(card, 12);
    let recovery = dialog(host.window, "Window recovery", 300);
    assert!(wait_for(
        || status_text(recovery) == "The agent opened a different conversation"
    ));

    let created = current_ticks() - 10_000_000;
    assert!(
        send_signal(
            install,
            store.path(),
            &signal(expected, Status::Working, created)
        )
        .unwrap()
    );
    assert!(wait_for(
        || status_text(recovery) == "Saved conversation confirmed"
    ));
    // SAFETY: this posts a scalar command to the test-owned modal dialog.
    let closed = unsafe { PostMessageW(recovery, WM_COMMAND, IDOK as WPARAM, 0) };
    assert_ne!(closed, 0);
    assert!(wait_for(|| store.load().is_ok_and(|loaded| {
        loaded
            .profile
            .groups
            .panels
            .iter()
            .find(|panel| panel.id == previous)
            .is_some_and(|panel| {
                panel.agent_sessions.len() == 1
                    && panel.agent_sessions[0]["Id"] == expected
                    && panel.agent_sessions[0]["CreatedUtcTicks"] == created
            })
    })));
    assert!(
        Inbox::open(store.path(), current_ticks())
            .unwrap()
            .unread(current_ticks())
            .any(|entry| entry.id == event)
    );
    drop(host);
    assert_eq!(
        [owner(resume_window.window), owner(sibling_window.window)],
        original_owners
    );
}
