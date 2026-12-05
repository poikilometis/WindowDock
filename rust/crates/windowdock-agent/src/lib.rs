//! WindowDock's hook protocol, live agent activity, and durable notification inbox.

mod activity;
mod command;
mod disk;
mod inbox;
mod outbox;
mod payload;
#[cfg(windows)]
mod pipe;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod posix_process;
mod resume;
mod signal;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod socket;
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
mod transport;

pub use activity::{
    Activity, ActivityTracker, Observation, PanelActivity, PanelIdentity, resolve_inbox_panel,
    resolve_panel,
};
pub use command::{
    AGENT_ID_VARIABLE, HOOK_MANIFEST, HookInvocation, PROFILE_VARIABLE, parse_status_args,
};
pub use inbox::{DirectoryHint, Inbox, InboxContext, InboxEntry, InboxMode, MAX_INBOX_ENTRIES};
pub use outbox::{MAX_OUTBOX_ENTRIES, OUTBOX_DIRECTORY, Outbox, OutboxItem};
pub use payload::{HookContext, MAX_HOOK_BYTES, parse_hook_payload};
#[cfg(windows)]
pub use pipe::{ContextServer, PipeRequest, PipeServer, query_context, send_signal};
#[cfg(windows)]
pub use pipe::{PipeRequest as AgentRequest, PipeServer as AgentServer};
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use posix_process::{
    ProcessTree, parent_chain, process_directory, process_executable, process_identity,
};
pub use resume::{ResumeExpectation, ResumeVerdict, SavedAgentSession, WindowIdentity};
pub use signal::{
    AgentSignal, HOOK_PROTOCOL, HookProcess, MAX_SIGNAL_BYTES, Provider, Status, TestStep,
    current_ticks, decode_signal, encode_frame, profile_pipe_name, read_frame, session_key,
    valid_event_ticks, valid_session_key,
};
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use socket::{AgentRequest, AgentServer, ContextServer, query_context, send_signal};
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
pub use transport::{ContextQuery, HookDelivery, deliver_hook, send_status};
