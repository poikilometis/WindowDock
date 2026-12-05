use std::{
    io::{self, Read, Write},
    path::Path,
    time::Duration,
};

use super::{Listener, Stream, with_client};

const SUFFIX: &str = ".context";
pub const MAX_CONTEXT_BYTES: usize = 128 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum ContextQuery {
    Workspaces = 1,
    AgentAttention = 2,
}

/// Read-only, same-user endpoint for the active desktop profile.
pub struct ContextServer {
    listener: Listener,
}

impl ContextServer {
    pub fn bind(install_dir: &Path, profile: &Path) -> io::Result<Self> {
        Ok(Self {
            listener: Listener::bind(install_dir, profile, SUFFIX)?,
        })
    }

    /// Serves at most one query. A missing or oversized answer writes a zero-length frame.
    pub fn serve_once<T: AsRef<[u8]>>(
        &mut self,
        wait: Duration,
        answer: impl FnOnce(ContextQuery) -> Option<T>,
    ) -> io::Result<()> {
        let Some((connection, deadline)) = self.listener.accept(wait)? else {
            return Ok(());
        };
        let mut stream = Stream {
            handle: &connection,
            deadline,
        };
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
}

/// Matches the released desktop's one-byte query and 32-bit little-endian response length.
pub fn query_context(
    install_dir: &Path,
    profile: &Path,
    query: ContextQuery,
) -> io::Result<Option<String>> {
    with_client(install_dir, profile, SUFFIX, |stream| {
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
    })
}
