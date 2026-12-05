use std::io::Cursor;

use serde_json::json;
use windowdock_agent::{
    AgentSignal, HookContext, HookInvocation, HookProcess, Provider, Status, TestStep,
    current_ticks, decode_signal, encode_frame, parse_hook_payload, parse_status_args, read_frame,
    session_key,
};

const CONVERSATION: &str = "12345678-9abc-4def-9123-456789abcdef";

#[test]
fn provider_callbacks_reduce_all_six_payload_shapes_to_metadata() {
    for (provider, event, notification, expected) in [
        (
            Provider::Claude,
            "Notification",
            "permission_prompt",
            Status::Waiting,
        ),
        (Provider::Codex, "UserPromptSubmit", "", Status::Working),
        (
            Provider::Gemini,
            "Notification",
            "ToolPermission",
            Status::Waiting,
        ),
        (Provider::Copilot, "AGENTSTOP", "", Status::Done),
        (Provider::Qwen, "StopFailure", "", Status::Error),
        (
            Provider::OpenCode,
            "session.execution.succeeded",
            "",
            Status::Done,
        ),
    ] {
        let session = if provider == Provider::OpenCode {
            "sesFixture_01"
        } else {
            CONVERSATION
        };
        let input = json!({
            "hook_event_name": event, "notification_type": notification, "session_id": session,
            "prompt": "private prompt", "transcript_path": "private transcript",
            "tool_input": { "command": "private tool arguments" }, "cwd": "Work"
        });
        let now = current_ticks();
        let context = HookContext {
            console_handle: 17,
            event_utc_ticks: now,
            ..HookContext::default()
        };
        let signal = parse_hook_payload(
            provider,
            Some(event),
            &serde_json::to_vec(&input).unwrap(),
            context,
        )
        .unwrap();
        assert_eq!(signal.status, expected);
        assert_eq!(signal.console_handle, 17);
        assert_eq!(signal.conversation_id.as_deref(), Some(session));
        assert_eq!(signal.session_key, Some(session_key(provider, session)));
        let frame = encode_frame(&signal, now).unwrap();
        assert!(!String::from_utf8_lossy(&frame[4..]).contains("private"));
        assert_eq!(read_frame(&mut Cursor::new(frame), now).unwrap(), signal);
    }
    assert_eq!(
        session_key(Provider::Codex, CONVERSATION),
        "codex:26631E0D6AB2E61E9ED74FB7611341C7C427E3B57E20271DBA4D28CC9567F708"
    );
}

#[test]
fn parser_rejects_mismatches_subagents_and_unrecognized_events() {
    assert!(
        parse_hook_payload(
            Provider::Codex,
            Some("Stop"),
            br#"{"hook_event_name":"SessionStart","session_id":"fake"}"#,
            HookContext::default()
        )
        .is_none()
    );
    assert!(
        parse_hook_payload(
            Provider::Claude,
            Some("Stop"),
            br#"{"session_id":"fake","is_subagent":true}"#,
            HookContext::default()
        )
        .is_none()
    );
    assert!(
        parse_hook_payload(
            Provider::Qwen,
            Some("Stop"),
            br#"{"session_id":"fake","agent_id":"sub"}"#,
            HookContext::default()
        )
        .is_none()
    );
    assert!(
        parse_hook_payload(
            Provider::Copilot,
            Some("AgentStop"),
            br#"{"sessionId":"fake","subagentId":"sub"}"#,
            HookContext::default()
        )
        .is_none()
    );
    assert!(
        parse_hook_payload(
            Provider::Claude,
            Some("Notification"),
            br#"{"session_id":"fake","notification_type":"idle_prompt"}"#,
            HookContext::default()
        )
        .is_none()
    );
    assert!(
        parse_hook_payload(
            Provider::Claude,
            Some("Unknown"),
            br#"{"session_id":"fake"}"#,
            HookContext::default()
        )
        .is_none()
    );

    let id = "123456789abc4def9123456789abcdef";
    let callback = json!({"session_id": format!("windowdock-test-{id}"), "windowdock_test_id": id});
    let signal = parse_hook_payload(
        Provider::Codex,
        Some("SessionStart"),
        &serde_json::to_vec(&callback).unwrap(),
        HookContext::default(),
    )
    .unwrap();
    assert_eq!(signal.status, Status::Probe);
    assert_eq!(signal.test_id.as_deref(), Some(id));
    assert_eq!(signal.test_step, Some(TestStep::Callback));
    assert!(signal.session_key.is_none() && signal.conversation_id.is_none());
    assert!(signal.is_valid(current_ticks()));
}

#[test]
fn reads_legacy_pascal_case_frames_and_bounds_messages() {
    let now = current_ticks();
    let legacy = r#"{"AgentId":null,"ConsoleHandle":0,"Directory":null,"EventUtcTicks":0,"Handle":671,"Message":"Агент ждёт ответа","ProcessChain":null,"Provider":null,"SessionKey":null,"Status":"waiting"}"#;
    let signal = decode_signal(legacy.as_bytes(), now).unwrap();
    assert_eq!(signal.handle, 671);
    assert_eq!(signal.status, Status::Waiting);
    assert_eq!(signal.message.as_deref(), Some("Агент ждёт ответа"));
    assert!(read_frame(&mut Cursor::new(u32::MAX.to_le_bytes()), now).is_err());

    for invalid in [
        AgentSignal {
            message: Some("🪟".repeat(1001)),
            ..signal.clone()
        },
        AgentSignal {
            process_chain: Some(vec![
                HookProcess {
                    id: 1,
                    start_ticks: now
                };
                25
            ]),
            ..signal.clone()
        },
        AgentSignal {
            event_utc_ticks: now + 2_000_000_000,
            ..signal.clone()
        },
        AgentSignal {
            session_key: Some("codex:raw-private-conversation".into()),
            provider: Some(Provider::Codex),
            ..signal
        },
    ] {
        assert!(!invalid.is_valid(now));
        assert!(encode_frame(&invalid, now).is_err());
    }
}

#[test]
fn installed_hooks_and_raw_status_use_their_existing_cli_shapes() {
    let now = current_ticks();
    let ticks = now.to_string();
    let hook = HookInvocation::parse(
        &[
            "--agent-hook",
            "codex",
            "--event",
            "Stop",
            "--event-ticks",
            &ticks,
        ],
        now,
    )
    .unwrap();
    assert_eq!(hook.provider, Provider::Codex);
    assert_eq!(hook.fallback_event.as_deref(), Some("Stop"));
    assert_eq!(hook.event_utc_ticks, now);
    assert!(HookInvocation::parse(&["--agent-hook", "unrecognized"], now).is_none());

    let probe =
        parse_status_args(&["--agent-status", "probe", "--hwnd", "671"], None, now).unwrap();
    assert_eq!((probe.status, probe.handle), (Status::Probe, 671));
    let message = format!("{}🪟", "é".repeat(1999));
    let status = parse_status_args(
        &["--agent-status", "working", "--message", &message],
        Some("launcher".into()),
        now,
    )
    .unwrap();
    assert_eq!(status.message.unwrap().encode_utf16().count(), 1999);
    assert!(parse_status_args(&["--agent-status", "done", "--hwnd"], None, now).is_none());
    assert!(parse_status_args(&["--agent-status", "done"], None, now).is_none());
}

#[cfg(windows)]
#[test]
fn existing_pipe_and_directory_hashes_are_unchanged() {
    use std::path::Path;
    use windowdock_agent::{DirectoryHint, profile_pipe_name};

    let installation = Path::new(r"B:\Builds\WindowDock\");
    let profile = Path::new(r"B:\Profiles\Work\..\Private\");
    assert_eq!(
        profile_pipe_name(installation, profile).unwrap(),
        "WindowDock.D9F2944B50950C40BDB2F902.8FCB67B3DA28B834D3FBFAA9"
    );
    let hint = DirectoryHint::from_path(profile.to_str().unwrap()).unwrap();
    assert_eq!(
        hint.key(),
        "directory:087718A1C3AC424457E8F8C06B89252509A48EF5B2FB2E4535EC1EB3AFB4B519"
    );
    assert_eq!(hint.label(), Some("Private"));
}
