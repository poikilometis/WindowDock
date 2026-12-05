use std::fmt::{self, Write as _};
use std::io::{self, Read};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::disk::absolute_path;

pub const HOOK_PROTOCOL: u32 = 1;
pub const MAX_SIGNAL_BYTES: usize = 16_384;
pub(crate) const UNIX_EPOCH_TICKS: i64 = 621_355_968_000_000_000;
pub(crate) const MAX_DATE_TICKS: i64 = 3_155_378_975_999_999_999;
pub(crate) const TICKS_PER_MILLISECOND: i64 = 10_000;
pub(crate) const TICKS_PER_MINUTE: i64 = 600_000_000;
pub(crate) const TICKS_PER_DAY: i64 = 24 * 60 * TICKS_PER_MINUTE;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Claude,
    Codex,
    Gemini,
    Copilot,
    Qwen,
    OpenCode,
}

impl Provider {
    pub const ALL: [Self; 6] = [
        Self::Claude,
        Self::Codex,
        Self::Gemini,
        Self::Copilot,
        Self::Qwen,
        Self::OpenCode,
    ];

    pub fn parse(id: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|provider| provider.as_str() == id)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Gemini => "gemini",
            Self::Copilot => "copilot",
            Self::Qwen => "qwen",
            Self::OpenCode => "opencode",
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
            Self::Gemini => "Gemini CLI",
            Self::Copilot => "GitHub Copilot CLI",
            Self::Qwen => "Qwen Code",
            Self::OpenCode => "OpenCode v2",
        }
    }

    pub const fn events(self) -> &'static [&'static str] {
        match self {
            Self::Claude => &[
                "SessionStart",
                "UserPromptSubmit",
                "PreToolUse",
                "PostToolUse",
                "PermissionRequest",
                "Notification",
                "Stop",
                "StopFailure",
                "SessionEnd",
            ],
            Self::Codex => &[
                "SessionStart",
                "UserPromptSubmit",
                "PreToolUse",
                "PostToolUse",
                "PermissionRequest",
                "Stop",
                "Interrupt",
                "SessionEnd",
            ],
            Self::Gemini => &[
                "SessionStart",
                "BeforeAgent",
                "BeforeTool",
                "AfterTool",
                "Notification",
                "AfterAgent",
                "SessionEnd",
            ],
            Self::Copilot => &[
                "sessionStart",
                "userPromptSubmitted",
                "notification",
                "agentStop",
                "errorOccurred",
                "sessionEnd",
            ],
            Self::Qwen => &[
                "SessionStart",
                "UserPromptSubmit",
                "PermissionRequest",
                "Stop",
                "StopFailure",
                "SessionEnd",
            ],
            Self::OpenCode => &[
                "session.created",
                "session.viewed",
                "session.execution.started",
                "session.execution.succeeded",
                "session.execution.failed",
                "session.execution.interrupted",
                "permission.asked",
                "permission.replied",
                "form.created",
                "form.replied",
                "session.deleted",
            ],
        }
    }

    /// Validates and canonicalizes an ID before it can enter launch arguments.
    pub fn conversation_id(self, value: &str) -> Option<String> {
        if self == Self::OpenCode {
            let suffix = value.strip_prefix("ses")?;
            return (value.len() <= 128
                && !suffix.is_empty()
                && !suffix.contains("..")
                && suffix
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte)))
            .then(|| value.to_owned());
        }
        let id = Uuid::try_parse(value).ok()?;
        (value.len() == 36 && !id.is_nil()).then(|| id.hyphenated().to_string())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Working,
    Waiting,
    Done,
    Error,
    #[default]
    Clear,
    Probe,
}

impl Status {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::Waiting => "waiting",
            Self::Done => "done",
            Self::Error => "error",
            Self::Clear => "clear",
            Self::Probe => "probe",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        [
            Self::Working,
            Self::Waiting,
            Self::Done,
            Self::Error,
            Self::Clear,
            Self::Probe,
        ]
        .into_iter()
        .find(|status| status.as_str() == value)
    }

    pub const fn needs_attention(self) -> bool {
        matches!(self, Self::Waiting | Self::Error)
    }

    pub const fn goes_in_inbox(self) -> bool {
        matches!(self, Self::Waiting | Self::Done | Self::Error)
    }
}

impl fmt::Display for Status {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TestStep {
    Started,
    Callback,
    Finished,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct HookProcess {
    pub id: i32,
    /// Process creation identity in the platform's protocol representation.
    pub start_ticks: i64,
}

/// A reduced hook signal. The raw provider payload never crosses the profile pipe.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct AgentSignal {
    #[serde(default)]
    pub handle: i64,
    #[serde(default)]
    pub agent_id: Option<String>,
    pub status: Status,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub provider: Option<Provider>,
    #[serde(default)]
    pub session_key: Option<String>,
    #[serde(default)]
    pub directory: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub conversation_created_utc_ticks: i64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub session_viewed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_step: Option<TestStep>,
    #[serde(default)]
    pub console_handle: i64,
    #[serde(default)]
    pub event_utc_ticks: i64,
    #[serde(default)]
    pub process_chain: Option<Vec<HookProcess>>,
}

fn is_zero(value: &i64) -> bool {
    *value == 0
}
fn is_false(value: &bool) -> bool {
    !*value
}

impl AgentSignal {
    pub fn is_valid(&self, now: i64) -> bool {
        let upper = now.saturating_add(2 * TICKS_PER_MINUTE).min(MAX_DATE_TICKS);
        if !valid_event_ticks(self.event_utc_ticks, now)
            || self.agent_id.as_deref().is_some_and(|id| !bounded(id, 256))
            || self
                .directory
                .as_deref()
                .is_some_and(|directory| !bounded(directory, 2048))
            || self
                .message
                .as_deref()
                .is_some_and(|message| !within_utf16(message, 2000) || message.contains('\0'))
            || self.process_chain.as_ref().is_some_and(|chain| {
                chain.len() > 24
                    || chain.iter().any(|process| {
                        process.id <= 0 || !(0..=upper).contains(&process.start_ticks)
                    })
            })
        {
            return false;
        }
        if let Some(test_id) = &self.test_id {
            return self.status == Status::Probe
                && self.test_step.is_some()
                && self.provider.is_some()
                && simple_uuid(test_id).is_some()
                && self.session_key.is_none()
                && self.conversation_id.is_none()
                && self.conversation_created_utc_ticks == 0
                && !self.session_viewed;
        }
        if self.test_step.is_some() {
            return false;
        }
        let Some(key) = &self.session_key else {
            return self.provider.is_none()
                && self.conversation_id.is_none()
                && self.conversation_created_utc_ticks == 0
                && !self.session_viewed
                && (self.handle != 0
                    || self
                        .agent_id
                        .as_deref()
                        .is_some_and(|id| !id.trim().is_empty()));
        };
        let Some(provider) = self.provider else {
            return false;
        };
        self.status != Status::Probe
            && valid_session_key(key, provider)
            && self
                .conversation_id
                .as_deref()
                .is_none_or(|id| provider.conversation_id(id).is_some())
            && (self.conversation_created_utc_ticks == 0
                || provider == Provider::OpenCode
                    && (UNIX_EPOCH_TICKS..=upper).contains(&self.conversation_created_utc_ticks))
            && (!self.session_viewed
                || provider == Provider::OpenCode && self.status == Status::Clear)
    }
}

pub fn current_ticks() -> i64 {
    system_time_ticks(SystemTime::now())
}

pub(crate) fn system_time_ticks(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(duration) => (UNIX_EPOCH_TICKS as u128 + duration.as_nanos() / 100)
            .min(MAX_DATE_TICKS as u128) as i64,
        Err(error) => {
            (UNIX_EPOCH_TICKS as u128).saturating_sub(error.duration().as_nanos() / 100) as i64
        }
    }
}

pub fn valid_event_ticks(ticks: i64, now: i64) -> bool {
    ticks == 0
        || (now.saturating_sub(7 * TICKS_PER_DAY).max(0)
            ..=now.saturating_add(2 * TICKS_PER_MINUTE).min(MAX_DATE_TICKS))
            .contains(&ticks)
}

pub fn session_key(provider: Provider, id: &str) -> String {
    format!("{}:{}", provider.as_str(), hash_hex(id.as_bytes()))
}

pub fn valid_session_key(key: &str, provider: Provider) -> bool {
    key.split_once(':').is_some_and(|(prefix, suffix)| {
        prefix == provider.as_str()
            && suffix.len() == 64
            && suffix
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'A'..=b'F').contains(&byte))
    })
}

pub(crate) fn simple_uuid(value: &str) -> Option<Uuid> {
    let id = Uuid::try_parse(value).ok()?;
    (value.len() == 32 && !id.is_nil()).then_some(id)
}

pub(crate) fn within_utf16(value: &str, max: usize) -> bool {
    value.len() <= max || value.encode_utf16().take(max + 1).count() <= max
}

pub(crate) fn bounded(value: &str, max: usize) -> bool {
    within_utf16(value, max) && !value.chars().any(char::is_control)
}

pub(crate) fn hash_hex(bytes: &[u8]) -> String {
    let hash = Sha256::digest(bytes);
    let mut result = String::with_capacity(64);
    for byte in hash {
        let _ = write!(result, "{byte:02X}");
    }
    result
}

/// Uses the same profile-specific local endpoint as existing WindowDock hooks.
pub fn profile_pipe_name(install_dir: &Path, profile: &Path) -> io::Result<String> {
    let installation = absolute_path(install_dir)?;
    let directory = absolute_path(profile)?;
    #[cfg(windows)]
    let (install_hash, profile_hash) = {
        let installation = installation.to_string_lossy();
        (
            hash_hex(invariant_upper(installation.trim_end_matches('\\')).as_bytes()),
            hash_hex(invariant_upper(&directory.to_string_lossy()).as_bytes()),
        )
    };
    #[cfg(not(windows))]
    let (install_hash, profile_hash) = (
        hash_hex(installation.as_os_str().as_encoded_bytes()),
        hash_hex(directory.as_os_str().as_encoded_bytes()),
    );
    Ok(format!(
        "WindowDock.{}.{}",
        &install_hash[..24],
        &profile_hash[..24]
    ))
}

pub(crate) fn invariant_upper(value: &str) -> String {
    value
        .chars()
        .map(|ch| {
            let mut upper = ch.to_uppercase();
            match (upper.next(), upper.next()) {
                (Some(mapped), None) => mapped,
                _ => ch,
            }
        })
        .collect()
}

pub fn decode_signal(bytes: &[u8], now: i64) -> Option<AgentSignal> {
    if !(2..=MAX_SIGNAL_BYTES).contains(&bytes.len()) {
        return None;
    }
    let signal: AgentSignal = serde_json::from_slice(bytes).ok()?;
    signal.is_valid(now).then_some(signal)
}

/// Writes the protocol's little-endian length and validated JSON body to a buffer.
pub fn encode_frame(signal: &AgentSignal, now: i64) -> io::Result<Vec<u8>> {
    if !signal.is_valid(now) {
        return Err(invalid_frame());
    }
    let mut frame = vec![0; 4];
    serde_json::to_writer(&mut frame, signal)?;
    let len = frame.len() - 4;
    if len > MAX_SIGNAL_BYTES {
        return Err(invalid_frame());
    }
    frame[..4].copy_from_slice(&(len as u32).to_le_bytes());
    Ok(frame)
}

/// Reads exactly one bounded frame. Transport implementations impose their own deadlines.
pub fn read_frame(stream: &mut impl Read, now: i64) -> io::Result<AgentSignal> {
    let mut header = [0; 4];
    stream.read_exact(&mut header)?;
    let length = u32::from_le_bytes(header) as usize;
    if !(2..=MAX_SIGNAL_BYTES).contains(&length) {
        return Err(invalid_frame());
    }
    let mut bytes = vec![0; length];
    stream.read_exact(&mut bytes)?;
    decode_signal(&bytes, now).ok_or_else(invalid_frame)
}

fn invalid_frame() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Invalid WindowDock agent frame")
}
