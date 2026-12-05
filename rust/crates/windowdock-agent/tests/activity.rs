use std::fs;
use std::path::Path;

use tempfile::tempdir;
use windowdock_agent::{
    ActivityTracker, AgentSignal, HookProcess, Inbox, InboxContext, InboxMode, Outbox,
    PanelIdentity, Provider, ResumeExpectation, ResumeVerdict, SavedAgentSession, Status,
    WindowIdentity, current_ticks, resolve_inbox_panel, session_key,
};

const CONVERSATION: &str = "12345678-9abc-4def-9123-456789abcdef";
const OTHER: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const MINUTE: i64 = 600_000_000;
const DAY: i64 = 24 * 60 * MINUTE;

fn signal(status: Status, moment: i64, project: &Path) -> AgentSignal {
    AgentSignal {
        provider: Some(Provider::Codex),
        session_key: Some(session_key(Provider::Codex, CONVERSATION)),
        conversation_id: Some(CONVERSATION.to_owned()),
        directory: Some(project.to_string_lossy().into_owned()),
        agent_id: Some("launcher".to_owned()),
        handle: 17,
        status,
        event_utc_ticks: moment,
        message: Some("private transcript".to_owned()),
        process_chain: Some(vec![HookProcess {
            id: 611,
            start_ticks: moment - 1,
        }]),
        ..AgentSignal::default()
    }
}

#[test]
fn replay_acknowledges_only_after_durable_write_and_sanitizes_existing_profiles() {
    let profile = tempdir().unwrap();
    let unrelated = tempdir().unwrap();
    let outbox = Outbox::open(profile.path()).unwrap();
    let now = current_ticks();
    let destination = profile.path().join("private-parent").join("Project");
    let signal = signal(Status::Waiting, now, &destination);
    assert!(outbox.enqueue(&signal, now).unwrap());
    assert!(outbox.enqueue(&signal, now).unwrap());
    let items = outbox.read(now).unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(
        items[0].directory.as_ref().unwrap().label(),
        Some("Project")
    );
    assert!(
        items[0].signal.conversation_id.is_none()
            && items[0].signal.agent_id.is_none()
            && items[0].signal.process_chain.is_none()
            && items[0].signal.directory.is_none()
            && items[0].signal.message.is_none()
    );

    let queue = fs::read_dir(profile.path().join("agent-outbox"))
        .unwrap()
        .filter_map(Result::ok)
        .find(|file| file.path().extension().is_some_and(|ext| ext == "json"))
        .unwrap();
    let serialized = fs::read_to_string(queue.path()).unwrap();
    for private in ["private", CONVERSATION, "ProcessChain", "AgentId", "Handle"] {
        assert!(!serialized.contains(private));
    }
    let mut elsewhere = Inbox::open(unrelated.path(), now).unwrap();
    assert!(outbox.replay(&mut elsewhere, now).is_err());

    let mut inbox = Inbox::open(profile.path(), now).unwrap();
    let inbox_file = profile.path().join("agent-inbox.json");
    fs::create_dir(&inbox_file).unwrap();
    assert!(outbox.replay(&mut inbox, now).is_err());
    assert_eq!(outbox.read(now).unwrap().len(), 1);
    fs::remove_dir(&inbox_file).unwrap();
    assert_eq!(outbox.replay(&mut inbox, now).unwrap(), 0);
    assert!(outbox.read(now).unwrap().is_empty());

    let mut reopened = Inbox::open(profile.path(), now).unwrap();
    let entry = reopened.unread(now).next().unwrap();
    assert_eq!(entry.project_label.as_deref(), Some("Project"));
    let id = entry.id.clone();
    assert!(!reopened.confirm_open(&id, false, now));
    assert_eq!(reopened.unread(now).count(), 1);
    assert!(reopened.toggle_snooze(&id, now));
    assert_eq!(reopened.next_refresh(now), Some(now + 15 * MINUTE));
    assert_eq!(reopened.unread(now).count(), 0);
    assert_eq!(reopened.unread(now + 16 * MINUTE).count(), 1);
    reopened.flush().unwrap();
    let mut restarted = Inbox::open(profile.path(), now).unwrap();
    assert_eq!(restarted.unread(now).count(), 0);
    assert!(restarted.confirm_open(&id, true, now));
    restarted.flush().unwrap();
    assert!(
        Inbox::open(profile.path(), now)
            .unwrap()
            .recent(now)
            .next()
            .unwrap()
            .read
    );
    let persisted = fs::read_to_string(inbox_file).unwrap();
    assert!(!persisted.contains("private") && !persisted.contains(CONVERSATION));
    assert!(persisted.contains("/Date("));
}

#[test]
fn existing_inbox_dates_and_limits_survive_loading_and_trimming() {
    let profile = tempdir().unwrap();
    let now = 639_004_896_000_000_000_i64;
    let fixture = r#"[{"Id":"123456789abc4def9123456789abcdef","Key":"panel:fixture","PanelId":"fixture","PanelLabel":"Local","ProjectKey":null,"ProjectLabel":null,"Provider":null,"Status":"done","ReceivedUtc":"\/Date(1764892800000)\/","Read":true}]"#;
    fs::write(profile.path().join("agent-inbox.json"), fixture).unwrap();
    let mut inbox = Inbox::open(profile.path(), now).unwrap();
    assert_eq!(inbox.recent(now).next().unwrap().received_utc, now);
    assert_eq!(inbox.recent(now + 30 * DAY).count(), 0);
    for index in 0..=250 {
        let signal = AgentSignal {
            status: Status::Done,
            ..AgentSignal::default()
        };
        inbox
            .record(
                &format!("panel:generated-{index}"),
                &signal,
                InboxContext::default(),
                now,
                InboxMode::Live,
            )
            .unwrap();
    }
    assert_eq!(inbox.recent(now).count(), 250);
    assert_eq!(inbox.recent(now).next().unwrap().key, "panel:generated-250");
    assert_eq!(inbox.next_refresh(now + 31 * DAY), None);
}

#[test]
fn activities_choose_a_unique_live_target_and_keep_stale_events_from_realerting() {
    let profile = tempdir().unwrap();
    let now = current_ticks();
    let mut inbox = Inbox::open(profile.path(), now).unwrap();
    let mut activity = ActivityTracker::default();
    let key = session_key(Provider::Codex, CONVERSATION);
    let bindings = [key.clone()];
    let target = PanelIdentity {
        id: "primary",
        window: WindowIdentity {
            handle: 17,
            process: None,
        },
        live: true,
        agent_id: Some("launcher"),
        hook_sessions: &bindings,
        inbox: InboxContext::default(),
    };
    let mut emitted = signal(Status::Working, now, profile.path());
    let first = activity.observe(emitted.clone(), &[target], |_| true, &mut inbox, now);
    assert!(first.acknowledged && first.inbox_id.is_none());
    assert!(activity.has_working_hook_session(&[target]));
    emitted.status = Status::Waiting;
    emitted.event_utc_ticks += 1;
    let waiting = activity.observe(emitted.clone(), &[target], |_| true, &mut inbox, now + 1);
    assert!(waiting.acknowledged && waiting.inbox_id.is_some());
    assert!(activity.activities()[0].needs_attention());

    let repeated = activity.observe(emitted.clone(), &[target], |_| true, &mut inbox, now + 2);
    assert!(repeated.acknowledged && repeated.inbox_id.is_none());
    let out_of_order = signal(Status::Done, now, profile.path());
    assert!(
        !activity
            .observe(out_of_order, &[target], |_| true, &mut inbox, now + 3)
            .changed
    );
    assert!(activity.panel("primary").unwrap().is_attention_badge());
    assert!(activity.clear_panel_attention("primary"));
    assert!(!activity.clear_panel_attention("primary"));
    let panel = activity.panel("primary").unwrap();
    assert!(!panel.is_attention_badge());
    assert_eq!(panel.status, Status::Waiting);
    assert_eq!(inbox.unread(now + 3).count(), 1);

    let entry = inbox.unread(now + 3).next().unwrap();
    let ambiguous = PanelIdentity {
        id: "duplicate",
        window: WindowIdentity {
            handle: 18,
            process: None,
        },
        ..target
    };
    assert!(resolve_inbox_panel(entry, &[target, ambiguous], |_| true).is_none());
    assert!(resolve_inbox_panel(entry, &[target], |_| false).is_none());
    assert_eq!(
        resolve_inbox_panel(entry, &[target], |_| true).unwrap().id,
        "primary"
    );
    activity.detach_panel("primary");
    assert!(activity.activity(&key).unwrap().panel_id.is_none());
    assert!(activity.panel("primary").is_none());
}

#[test]
fn conversation_resume_requires_identity_directory_and_an_older_opencode_session() {
    let profile = tempdir().unwrap();
    let now = current_ticks() / 10_000 * 10_000;
    let mut delivered = signal(Status::Working, now, profile.path());
    let expected = SavedAgentSession::from_signal(&delivered).unwrap();
    let window = WindowIdentity {
        handle: 17,
        process: delivered
            .process_chain
            .as_ref()
            .and_then(|chain| chain.first().copied()),
    };
    let mut proof = ResumeExpectation {
        expected,
        started_utc: now,
        launch_token: Some("launcher".into()),
        is_resume_launch: true,
    };
    assert_eq!(
        proof.check(&delivered, window, true),
        Some(ResumeVerdict::Confirmed)
    );
    delivered.conversation_id = Some(OTHER.into());
    assert_eq!(
        proof.check(&delivered, window, true),
        Some(ResumeVerdict::Mismatch)
    );
    delivered.agent_id = Some("other.launcher".into());
    assert_eq!(proof.check(&delivered, window, true), None);
    proof.launch_token = None;
    assert_eq!(proof.check(&delivered, window, false), None);
    assert_eq!(
        proof.check(&delivered, window, true),
        Some(ResumeVerdict::Mismatch)
    );

    let id = "ses_existing";
    delivered.conversation_id = Some(id.into());
    delivered.provider = Some(Provider::OpenCode);
    delivered.session_key = Some(session_key(Provider::OpenCode, id));
    delivered.conversation_created_utc_ticks = 0;
    proof.expected = SavedAgentSession::from_signal(&delivered).unwrap();
    proof.started_utc = now + 5;
    assert_eq!(proof.check(&delivered, window, true), None);
    delivered.conversation_created_utc_ticks = now;
    assert_eq!(
        proof.check(&delivered, window, true),
        Some(ResumeVerdict::Mismatch)
    );
    delivered.conversation_created_utc_ticks = now - DAY;
    assert_eq!(
        proof.check(&delivered, window, true),
        Some(ResumeVerdict::Confirmed)
    );
    proof.expected.created_utc_ticks = now - DAY - 10_000;
    assert_eq!(
        proof.check(&delivered, window, true),
        Some(ResumeVerdict::Mismatch)
    );
    assert_eq!(
        proof.expected.direct_arguments(true).as_deref(),
        Some("--standalone --session ses_existing")
    );
}
