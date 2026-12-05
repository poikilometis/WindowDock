use std::process::Command;

use windowdock_agent::{
    AgentSignal, Inbox, InboxContext, InboxMode, Provider, Status, current_ticks, send_signal,
    session_key,
};
use windowdock_profile::{Profile, ProfileStore};
use windowdock_projects::{ProjectProfile, write_projects};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM},
    UI::WindowsAndMessaging::*,
};

use super::{agent_card, capture::DESKTOP_TESTS, click_tab, start, wait_for};

const LIST: i32 = 110;
const WAITING_ONLY: i32 = 13;

fn rows(card: HWND) -> Vec<String> {
    // SAFETY: These listbox messages read the test-owned card. The text buffer
    // is bounded before requesting the synchronous native copy.
    unsafe {
        let count = SendDlgItemMessageW(card, LIST, LB_GETCOUNT, 0, 0);
        (0..usize::try_from(count).unwrap_or_default())
            .filter_map(|index| {
                let length = SendDlgItemMessageW(card, LIST, LB_GETTEXTLEN, index, 0);
                let length = usize::try_from(length)
                    .ok()
                    .filter(|length| *length <= 4096)?;
                let mut text = vec![0_u16; length + 1];
                let written =
                    SendDlgItemMessageW(card, LIST, LB_GETTEXT, index, text.as_mut_ptr() as LPARAM);
                let written = usize::try_from(written)
                    .ok()
                    .filter(|written| *written <= length)?;
                Some(String::from_utf16_lossy(&text[..written]))
            })
            .collect()
    }
}

fn record(
    inbox: &mut Inbox,
    time: i64,
    project: Option<&ProjectProfile>,
    label: &str,
    status: Status,
) -> String {
    let key = session_key(Provider::OpenCode, &format!("ses_{time}"));
    inbox
        .record(
            &key,
            &AgentSignal {
                status,
                event_utc_ticks: time,
                ..AgentSignal::default()
            },
            InboxContext {
                panel_label: Some(label),
                project_id: project.map(|project| project.id.as_str()),
                project_label: project.map(|_| "Earlier project name"),
                ..InboxContext::default()
            },
            time,
            InboxMode::Live,
        )
        .unwrap()
}

#[test]
fn inbox_prioritizes_attention_and_groups_projects_and_live_filter_persists() {
    let _desktop = DESKTOP_TESTS
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let scratch = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(scratch.path().join("inbox"));
    let mut profile = Profile::default();
    let zulu = ProjectProfile {
        name: "Zulu project".into(),
        ..ProjectProfile::new(&profile.settings.current().id)
    };
    let alpha = ProjectProfile {
        name: "Alpha project".into(),
        ..ProjectProfile::new(&profile.settings.current().id)
    };
    write_projects(&mut profile, &[zulu.clone(), alpha.clone()]).unwrap();
    store.save(&profile).unwrap();
    let now = current_ticks();
    let second = 10_000_000;
    let mut inbox = Inbox::open(store.path(), now).unwrap();
    record(
        &mut inbox,
        now - 60 * second,
        Some(&zulu),
        "Old request",
        Status::Waiting,
    );
    record(
        &mut inbox,
        now - 25 * second,
        Some(&alpha),
        "Recent failure",
        Status::Error,
    );
    record(
        &mut inbox,
        now - 10 * second,
        Some(&zulu),
        "Project completion",
        Status::Done,
    );
    let snoozed = record(
        &mut inbox,
        now - 5 * second,
        Some(&alpha),
        "Snoozed request",
        Status::Waiting,
    );
    inbox.toggle_snooze(&snoozed, now);
    record(
        &mut inbox,
        now - second,
        None,
        "Independent completion",
        Status::Done,
    );
    inbox.flush().unwrap();

    let executable = super::test_executable();
    let host = start(
        Command::new(&executable)
            .arg("--data-dir")
            .arg(store.path())
            .args(["--language", "en"]),
        "WindowDock",
    );
    click_tab(host.window, 5);
    let card = agent_card(host.window);
    assert!(!card.is_null());
    assert_eq!(
        rows(card),
        [
            "Zulu project · Old request · Requested input",
            "Project completion · Done",
            "Alpha project · Recent failure · Error",
            "Other sessions · Independent completion · Done",
        ]
    );
    // SAFETY: The control IDs and row indices belong to this isolated native inbox.
    unsafe {
        assert_eq!(IsWindowVisible(GetDlgItem(card, WAITING_ONLY)), 0);
        assert!(
            SendDlgItemMessageW(card, LIST, LB_GETITEMHEIGHT, 0, 0)
                > SendDlgItemMessageW(card, LIST, LB_GETITEMHEIGHT, 1, 0)
        );
    }
    click_tab(card, 2);
    assert!(wait_for(|| {
        let history = rows(card);
        history.len() == 5
            && history[0].starts_with("Other sessions · Independent completion")
            && history[1].starts_with("Alpha project · Snoozed request")
    }));

    let install = executable.parent().unwrap();
    let signal = |id: &str, status| AgentSignal {
        status,
        provider: Some(Provider::OpenCode),
        session_key: Some(session_key(Provider::OpenCode, id)),
        event_utc_ticks: current_ticks(),
        ..AgentSignal::default()
    };
    send_signal(
        install,
        store.path(),
        &signal("ses_inbox_fixture_working", Status::Working),
    )
    .unwrap();
    click_tab(card, 3);
    assert!(wait_for(|| rows(card)
        .iter()
        .any(|label| label.ends_with("Working"))));
    // SAFETY: Visibility is read from the test-owned Live checkbox.
    let live_has_filter = unsafe { IsWindowVisible(GetDlgItem(card, WAITING_ONLY)) != 0 };
    assert!(live_has_filter);
    click_tab(card, WAITING_ONLY);
    assert!(wait_for(|| rows(card) == ["No sessions need attention."]));
    send_signal(
        install,
        store.path(),
        &signal("ses_inbox_fixture_waiting", Status::Waiting),
    )
    .unwrap();
    assert!(wait_for(|| {
        let live = rows(card);
        live.len() == 1 && live[0].ends_with("Needs input")
    }));
    click_tab(card, WAITING_ONLY);
    assert!(wait_for(|| {
        let live = rows(card);
        live.len() == 2 && live[0].ends_with("Needs input") && live[1].ends_with("Working")
    }));
    click_tab(card, WAITING_ONLY);
    assert!(wait_for(|| rows(card).len() == 1));
    click_tab(card, 8);
    assert!(wait_for(|| agent_card(host.window).is_null()));
    click_tab(host.window, 5);
    let reopened = agent_card(host.window);
    assert!(!reopened.is_null());
    click_tab(reopened, 3);
    assert!(wait_for(|| {
        let live = rows(reopened);
        live.len() == 1 && live[0].ends_with("Needs input")
    }));
}
