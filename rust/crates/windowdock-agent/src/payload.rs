use serde::Deserialize;

use crate::signal::{MAX_DATE_TICKS, UNIX_EPOCH_TICKS, bounded, simple_uuid, within_utf16};
use crate::{AgentSignal, HookProcess, Provider, Status, TestStep, session_key};

const MAX_HOOK_CHARACTERS: usize = 2 * 1024 * 1024;
/// A UTF-8 byte limit that also accommodates the existing UTF-16 character limit.
pub const MAX_HOOK_BYTES: usize = 3 * MAX_HOOK_CHARACTERS + 3;
const TEST_PREFIX: &str = "windowdock-test-";

#[derive(Clone, Debug, Default)]
pub struct HookContext {
    pub agent_id: Option<String>,
    pub console_handle: i64,
    pub process_chain: Vec<HookProcess>,
    pub event_utc_ticks: i64,
}

// Serde skips unrecognized keys, including prompts, transcript paths, tool input and output.
#[derive(Deserialize)]
struct Metadata {
    hook_event_name: Option<String>,
    notification_type: Option<String>,
    session_id: Option<String>,
    thread_id: Option<String>,
    #[serde(rename = "sessionId")]
    camel_session_id: Option<String>,
    cwd: Option<String>,
    windowdock_test_id: Option<String>,
    session_created_ticks: Option<String>,
    is_subagent: Option<bool>,
    agent_id: Option<String>,
    #[serde(rename = "isSubagent")]
    camel_is_subagent: Option<bool>,
    #[serde(rename = "subagentId")]
    camel_subagent_id: Option<String>,
}

/// Extracts metadata from supported provider callbacks without retaining the payload.
pub fn parse_hook_payload(
    provider: Provider,
    fallback_event: Option<&str>,
    bytes: &[u8],
    context: HookContext,
) -> Option<AgentSignal> {
    if bytes.len() > MAX_HOOK_BYTES {
        return None;
    }
    let json = std::str::from_utf8(bytes)
        .ok()?
        .trim_start_matches('\u{feff}');
    if !within_utf16(json, MAX_HOOK_CHARACTERS) {
        return None;
    }
    let payload: Metadata = serde_json::from_str(json).ok()?;
    let fallback = fallback_event.filter(|event| !event.is_empty());
    let supplied = payload.hook_event_name.as_deref().or(fallback)?;
    let same_event = |known: &str, value: &str| {
        if provider == Provider::Copilot {
            known.eq_ignore_ascii_case(value)
        } else {
            known == value
        }
    };
    if fallback.is_some_and(|fallback| !same_event(supplied, fallback)) {
        return None;
    }
    let event = provider
        .events()
        .iter()
        .copied()
        .find(|event| same_event(event, supplied))?;
    if payload.is_subagent == Some(true)
        || provider == Provider::Qwen && payload.agent_id.is_some()
        || provider == Provider::Copilot
            && (payload.camel_is_subagent == Some(true) || payload.camel_subagent_id.is_some())
    {
        return None;
    }
    let status = map_status(provider, event, payload.notification_type.as_deref())?;
    let session = payload
        .session_id
        .or(payload.thread_id)
        .or(payload.camel_session_id)?;
    if session.trim().is_empty() || !bounded(&session, 512) {
        return None;
    }

    let mut signal = AgentSignal {
        provider: Some(provider),
        directory: Some(
            payload
                .cwd
                .filter(|directory| bounded(directory, 2048))
                .unwrap_or_default(),
        ),
        agent_id: context.agent_id,
        console_handle: context.console_handle,
        event_utc_ticks: context.event_utc_ticks,
        process_chain: Some(context.process_chain),
        ..AgentSignal::default()
    };
    if let Some(test_id) = payload.windowdock_test_id {
        if event != provider.events()[0]
            || simple_uuid(&test_id).is_none()
            || session.strip_prefix(TEST_PREFIX) != Some(&test_id)
        {
            return None;
        }
        signal.status = Status::Probe;
        signal.test_id = Some(test_id);
        signal.test_step = Some(TestStep::Callback);
        return Some(signal);
    }

    signal.status = status;
    signal.session_key = Some(session_key(provider, &session));
    signal.conversation_id = provider.conversation_id(&session);
    if provider == Provider::OpenCode {
        signal.conversation_created_utc_ticks = payload
            .session_created_ticks
            .as_deref()
            .and_then(creation_ticks)
            .unwrap_or_default();
        signal.session_viewed = event == "session.viewed";
    }
    signal.message = Some(
        match status {
            Status::Waiting => "The agent is requesting permission",
            Status::Error => "Agent error",
            _ => "",
        }
        .to_owned(),
    );
    Some(signal)
}

fn creation_ticks(value: &str) -> Option<i64> {
    if !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let ticks = value.parse().ok()?;
    (UNIX_EPOCH_TICKS..=MAX_DATE_TICKS)
        .contains(&ticks)
        .then_some(ticks)
}

fn map_status(provider: Provider, event: &str, notification: Option<&str>) -> Option<Status> {
    let status = match provider {
        Provider::Copilot => match event {
            "sessionStart" | "sessionEnd" => Status::Clear,
            "userPromptSubmitted" => Status::Working,
            "agentStop" => Status::Done,
            "errorOccurred" => Status::Error,
            "notification"
                if matches!(
                    notification,
                    Some("permission_prompt" | "elicitation_dialog")
                ) =>
            {
                Status::Waiting
            }
            _ => return None,
        },
        Provider::OpenCode => match event {
            "session.created"
            | "session.viewed"
            | "session.deleted"
            | "session.execution.interrupted" => Status::Clear,
            "session.execution.started" | "permission.replied" | "form.replied" => Status::Working,
            "session.execution.succeeded" => Status::Done,
            "session.execution.failed" => Status::Error,
            "permission.asked" | "form.created" => Status::Waiting,
            _ => return None,
        },
        _ => match event {
            "SessionStart" | "SessionEnd" | "Interrupt" => Status::Clear,
            "Stop" | "AfterAgent" => Status::Done,
            "StopFailure" => Status::Error,
            "PermissionRequest" => Status::Waiting,
            "Notification"
                if provider == Provider::Claude
                    && matches!(
                        notification,
                        Some("permission_prompt" | "elicitation_dialog")
                    ) =>
            {
                Status::Waiting
            }
            "Notification"
                if provider == Provider::Gemini && notification == Some("ToolPermission") =>
            {
                Status::Waiting
            }
            "UserPromptSubmit" | "BeforeAgent" | "PreToolUse" | "PostToolUse" | "BeforeTool"
            | "AfterTool" => Status::Working,
            _ => return None,
        },
    };
    Some(status)
}
