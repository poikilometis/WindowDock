use crate::{AgentSignal, HOOK_PROTOCOL, Provider, Status, valid_event_ticks};

pub const AGENT_ID_VARIABLE: &str = "WINDOWDOCK_AGENT_ID";
pub const PROFILE_VARIABLE: &str = "WINDOWDOCK_DATA_DIR";
pub const HOOK_MANIFEST: &str = "WindowDock.integration.json";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookInvocation {
    pub provider: Provider,
    pub fallback_event: Option<String>,
    pub event_utc_ticks: i64,
}

impl HookInvocation {
    /// Parses the arguments sent by the hook adapters and OpenCode plugin.
    pub fn parse(args: &[impl AsRef<str>], now: i64) -> Option<Self> {
        let [command, provider, options @ ..] = args else {
            return None;
        };
        if command.as_ref() != "--agent-hook" {
            return None;
        }
        let provider = Provider::parse(provider.as_ref())?;
        let mut fallback_event = None;
        let mut ticks = 0;
        let (pairs, extra) = options.as_chunks::<2>();
        if extra
            .first()
            .is_some_and(|option| option.as_ref() == "--protocol")
        {
            return None;
        }
        for [option, value] in pairs {
            match option.as_ref() {
                "--event" => fallback_event = Some(value.as_ref().to_owned()),
                "--event-ticks" => ticks = value.as_ref().trim().parse().unwrap_or_default(),
                "--protocol" if value.as_ref().parse() != Ok(HOOK_PROTOCOL) => return None,
                _ => {}
            }
        }
        if !valid_event_ticks(ticks, now) {
            return None;
        }
        if ticks == 0 {
            ticks = now;
        }
        Some(Self {
            provider,
            fallback_event,
            event_utc_ticks: ticks,
        })
    }
}

/// Parses the existing standalone `--agent-status` command, including legacy probes.
pub fn parse_status_args(
    args: &[impl AsRef<str>],
    inherited_agent_id: Option<String>,
    now: i64,
) -> Option<AgentSignal> {
    let [command, status, options @ ..] = args else {
        return None;
    };
    let (pairs, extra) = options.as_chunks::<2>();
    if command.as_ref() != "--agent-status" || !extra.is_empty() {
        return None;
    }
    let mut signal = AgentSignal {
        agent_id: inherited_agent_id,
        status: Status::parse(status.as_ref())?,
        message: Some(String::new()),
        ..AgentSignal::default()
    };
    for [option, value] in pairs {
        let value = value.as_ref();
        match option.as_ref() {
            "--hwnd" => signal.handle = value.trim().parse().ok()?,
            "--agent-id" => signal.agent_id = Some(value.to_owned()),
            "--message" => signal.message = Some(truncate_message(value).to_owned()),
            _ => return None,
        }
    }
    signal.is_valid(now).then_some(signal)
}

fn truncate_message(value: &str) -> &str {
    let mut units = 0;
    for (index, ch) in value.char_indices() {
        units += ch.len_utf16();
        if units > 2000 {
            return &value[..index];
        }
    }
    value
}
