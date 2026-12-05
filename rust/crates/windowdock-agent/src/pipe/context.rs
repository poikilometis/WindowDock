use std::{io, path::Path, time::Duration};

use super::{Listener, Stream, with_client};
use crate::{
    ContextQuery,
    transport::{CONTEXT_SUFFIX, request_context, serve_context},
};

/// Read-only, same-user endpoint for the active desktop profile.
pub struct ContextServer {
    listener: Listener,
}

impl ContextServer {
    pub fn bind(install_dir: &Path, profile: &Path) -> io::Result<Self> {
        Ok(Self {
            listener: Listener::bind(install_dir, profile, CONTEXT_SUFFIX)?,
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
        serve_context(&mut stream, answer)
    }
}

/// Matches the released desktop's one-byte query and 32-bit little-endian response length.
pub fn query_context(
    install_dir: &Path,
    profile: &Path,
    query: ContextQuery,
) -> io::Result<Option<String>> {
    with_client(install_dir, profile, CONTEXT_SUFFIX, |stream| {
        request_context(stream, query)
    })
}
