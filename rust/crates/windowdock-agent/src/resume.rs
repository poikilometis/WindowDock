use serde::{Deserialize, Serialize};

use crate::disk::{directory_identity, normalize_directory};
use crate::signal::TICKS_PER_MILLISECOND;
use crate::{AgentSignal, HookProcess, Provider, Status, valid_session_key};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct SavedAgentSession {
    pub provider: Provider,
    pub id: String,
    pub key: String,
    pub directory: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub created_utc_ticks: i64,
}

fn is_zero(value: &i64) -> bool {
    *value == 0
}

impl SavedAgentSession {
    /// Call only after the user enables remembering conversations for recovery.
    pub fn from_signal(signal: &AgentSignal) -> Option<Self> {
        let provider = signal.provider?;
        let key = signal.session_key.as_ref()?.clone();
        let id = provider.conversation_id(signal.conversation_id.as_deref()?)?;
        let directory = signal.directory.as_deref()?;
        if signal.test_id.is_some()
            || !valid_session_key(&key, provider)
            || normalize_directory(directory, false).is_none()
        {
            return None;
        }
        Some(Self {
            provider,
            id,
            key,
            directory: directory.to_owned(),
            created_utc_ticks: signal.conversation_created_utc_ticks,
        })
    }

    pub fn direct_arguments(&self, standalone_open_code: bool) -> Option<String> {
        let id = self.provider.conversation_id(&self.id)?;
        let command = match self.provider {
            Provider::Codex => "resume ",
            Provider::Copilot => "--resume=",
            Provider::OpenCode if standalone_open_code => "--standalone --session ",
            Provider::OpenCode => "--session ",
            _ => "--resume ",
        };
        Some(format!("{command}{id}"))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WindowIdentity {
    pub handle: i64,
    pub process: Option<HookProcess>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResumeExpectation {
    pub expected: SavedAgentSession,
    pub started_utc: i64,
    pub launch_token: Option<String>,
    pub is_resume_launch: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResumeVerdict {
    Confirmed,
    Mismatch,
}

impl ResumeExpectation {
    /// Requires a provider event for the actual conversation, directory and launcher or window.
    pub fn check(
        &self,
        signal: &AgentSignal,
        window: WindowIdentity,
        process_is_unique: bool,
    ) -> Option<ResumeVerdict> {
        let provider = self.expected.provider;
        let opencode_launch = self.is_resume_launch && provider == Provider::OpenCode;
        let earliest = if opencode_launch {
            self.started_utc - self.started_utc % TICKS_PER_MILLISECOND
        } else {
            self.started_utc
        };
        if signal.test_id.is_some()
            || signal.status == Status::Probe
            || signal.event_utc_ticks <= 0
            || signal.event_utc_ticks < earliest
            || signal.provider != Some(provider)
            || signal
                .session_key
                .as_deref()
                .is_none_or(|key| key.trim().is_empty())
            || !same_directory(&self.expected.directory, signal.directory.as_deref()?)
        {
            return None;
        }

        let actual = provider.conversation_id(signal.conversation_id.as_deref()?)?;
        let expected = provider.conversation_id(&self.expected.id)?;
        let owned = if let Some(token) = &self.launch_token {
            signal.agent_id.as_ref() == Some(token)
        } else {
            signal.console_handle != 0 && signal.console_handle == window.handle
                || process_is_unique
                    && window.process.is_some_and(|process| {
                        process.start_ticks > 0
                            && signal
                                .process_chain
                                .as_ref()
                                .is_some_and(|chain| chain.contains(&process))
                    })
        };
        if !owned {
            return None;
        }
        if actual != expected {
            return Some(ResumeVerdict::Mismatch);
        }
        let created = signal.conversation_created_utc_ticks;
        if self.expected.created_utc_ticks > 0 {
            if created <= 0 {
                return None;
            }
            if created != self.expected.created_utc_ticks {
                return Some(ResumeVerdict::Mismatch);
            }
        }
        if !opencode_launch {
            return Some(ResumeVerdict::Confirmed);
        }
        if created <= 0 {
            return None;
        }
        // A missing session can cause OpenCode to reuse the requested ID for a new conversation.
        Some(if created < earliest {
            ResumeVerdict::Confirmed
        } else {
            ResumeVerdict::Mismatch
        })
    }
}

fn same_directory(first: &str, second: &str) -> bool {
    normalize_directory(first, false)
        .zip(normalize_directory(second, false))
        .is_some_and(|(first, second)| directory_identity(&first) == directory_identity(&second))
}
