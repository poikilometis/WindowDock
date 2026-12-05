use std::{
    io::{self, Read, Write},
    path::Path,
    time::Duration,
};

use crate::{AgentSignal, Outbox, current_ticks, send_signal};

pub(crate) const CONTEXT_SUFFIX: &str = ".context";
pub(crate) const CLIENT_TIMEOUT: Duration = Duration::from_millis(1800);
pub(crate) const REQUEST_TIMEOUT: Duration = Duration::from_millis(1400);
pub(crate) const PARALLEL_READERS: usize = 4;
const MAX_CONTEXT_BYTES: usize = 128 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum ContextQuery {
    Workspaces = 1,
    AgentAttention = 2,
}

pub(crate) fn serve_context<T: AsRef<[u8]>>(
    stream: &mut (impl Read + Write),
    answer: impl FnOnce(ContextQuery) -> Option<T>,
) -> io::Result<()> {
    let mut request = [0];
    stream.read_exact(&mut request)?;
    let response = match request[0] {
        1 => answer(ContextQuery::Workspaces),
        2 => answer(ContextQuery::AgentAttention),
        _ => None,
    };
    let bytes = response
        .as_ref()
        .map(AsRef::as_ref)
        .filter(|data| data.len() <= MAX_CONTEXT_BYTES)
        .unwrap_or_default();
    stream.write_all(&(bytes.len() as u32).to_le_bytes())?;
    stream.write_all(bytes)
}

pub(crate) fn request_context(
    stream: &mut (impl Read + Write),
    query: ContextQuery,
) -> io::Result<Option<String>> {
    stream.write_all(&[query as u8])?;
    let mut header = [0; 4];
    stream.read_exact(&mut header)?;
    let length = u32::from_le_bytes(header) as usize;
    if length == 0 {
        return Ok(None);
    }
    if length > MAX_CONTEXT_BYTES {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    let mut bytes = vec![0; length];
    stream.read_exact(&mut bytes)?;
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookDelivery {
    Delivered,
    Unmatched,
    Queued,
}

/// Preserves the standalone `--agent-status` exit-code contract.
pub fn send_status(install_dir: &Path, profile: &Path, signal: &AgentSignal) -> i32 {
    match send_signal(install_dir, profile, signal) {
        Ok(true) => 0,
        Ok(false) => 4,
        Err(error) if invalid_input(&error) => 2,
        Err(_) => 3,
    }
}

/// Queues eligible events if transport is unavailable. Rejections are reported as unmatched.
pub fn deliver_hook(
    install_dir: &Path,
    profile: &Path,
    signal: &AgentSignal,
) -> io::Result<HookDelivery> {
    match send_signal(install_dir, profile, signal) {
        Ok(true) => Ok(HookDelivery::Delivered),
        Ok(false) => Ok(HookDelivery::Unmatched),
        Err(error) if invalid_input(&error) => Err(error),
        Err(error) => {
            if Outbox::open(profile)?.enqueue(signal, current_ticks())? {
                Ok(HookDelivery::Queued)
            } else {
                Err(error)
            }
        }
    }
}

fn invalid_input(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::InvalidData | io::ErrorKind::InvalidInput
    )
}
