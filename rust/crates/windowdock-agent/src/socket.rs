use std::{
    fs::{self, DirBuilder, File, Metadata, OpenOptions},
    io::{self, Read, Write},
    os::{
        fd::{AsFd, OwnedFd},
        unix::{
            fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
            net::{UnixListener, UnixStream},
        },
    },
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    fs::OFlags,
    io::Errno,
    net::{AddressFamily, SocketAddrUnix, SocketType, connect},
    process::geteuid,
};

use crate::{
    AgentSignal, ContextQuery, current_ticks, encode_frame, profile_pipe_name, read_frame,
    transport::{
        CLIENT_TIMEOUT, CONTEXT_SUFFIX, PARALLEL_READERS, REQUEST_TIMEOUT, request_context,
        serve_context,
    },
};

/// A v1 listener scoped to one installation, data profile and effective user.
pub struct AgentServer(Arc<Endpoint>);

impl AgentServer {
    pub fn bind(install_dir: &Path, profile: &Path) -> io::Result<Self> {
        Endpoint::bind(install_dir, profile, "").map(|endpoint| Self(Arc::new(endpoint)))
    }

    pub fn bind_parallel(install_dir: &Path, profile: &Path) -> io::Result<Vec<Self>> {
        let Self(endpoint) = Self::bind(install_dir, profile)?;
        Ok((0..PARALLEL_READERS)
            .map(|_| Self(Arc::clone(&endpoint)))
            .collect())
    }

    /// One bounded request. Serve the socket outside the desktop thread.
    pub fn receive(&mut self, connect_timeout: Duration) -> io::Result<Option<AgentRequest>> {
        let Some(mut stream) = self.0.accept(connect_timeout)? else {
            return Ok(None);
        };
        match read_frame(&mut stream, current_ticks()) {
            Ok(signal) => Ok(Some(AgentRequest { stream, signal })),
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                stream.write_all(&[0])?;
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }
}

pub struct AgentRequest {
    stream: Stream,
    signal: AgentSignal,
}

impl AgentRequest {
    pub fn signal(&self) -> &AgentSignal {
        &self.signal
    }

    pub fn take_signal(&mut self) -> AgentSignal {
        std::mem::take(&mut self.signal)
    }

    pub fn respond(mut self, accepted: bool) -> io::Result<()> {
        self.stream.write_all(&[u8::from(accepted)])
    }
}

/// The workspace context socket serves bounded, read-only requests.
pub struct ContextServer(Endpoint);

impl ContextServer {
    pub fn bind(install_dir: &Path, profile: &Path) -> io::Result<Self> {
        Endpoint::bind(install_dir, profile, CONTEXT_SUFFIX).map(Self)
    }

    pub fn serve_once<T: AsRef<[u8]>>(
        &mut self,
        wait: Duration,
        answer: impl FnOnce(ContextQuery) -> Option<T>,
    ) -> io::Result<()> {
        match self.0.accept(wait)? {
            Some(mut stream) => serve_context(&mut stream, answer),
            None => Ok(()),
        }
    }
}

pub fn send_signal(install_dir: &Path, profile: &Path, signal: &AgentSignal) -> io::Result<bool> {
    let data = encode_frame(signal, current_ticks())?;
    let mut stream = client(install_dir, profile, "")?;
    stream.write_all(&data)?;
    let mut response = [0];
    stream.read_exact(&mut response)?;
    Ok(response[0] == 1)
}

pub fn query_context(
    install_dir: &Path,
    profile: &Path,
    query: ContextQuery,
) -> io::Result<Option<String>> {
    request_context(&mut client(install_dir, profile, CONTEXT_SUFFIX)?, query)
}

struct Endpoint {
    listener: UnixListener,
    path: PathBuf,
    socket_id: (u64, u64),
    claim: File,
}

impl Endpoint {
    fn bind(install_dir: &Path, profile: &Path, suffix: &str) -> io::Result<Self> {
        let path = endpoint_path(install_dir, profile, suffix, true)?;
        let claim = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(OFlags::NOFOLLOW.bits() as i32)
            .open(claim_path(&path))?;
        let claim_metadata = claim.metadata()?;
        if !claim_metadata.is_file() || !same_user(&claim_metadata, 0o077) {
            return Err(private_endpoint());
        }
        claim.try_lock().map_err(io::Error::from)?;
        // The lock file stays put across crashes and releases. Only its holder can
        // remove an owned, stale socket with this exact name.
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_socket() && same_user(&metadata, 0) => {
                fs::remove_file(&path)?;
            }
            Ok(_) => return Err(private_endpoint()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let listener = UnixListener::bind(&path)?;
        let endpoint = Self {
            listener,
            socket_id: file_id(&fs::symlink_metadata(&path)?),
            path,
            claim,
        };
        fs::set_permissions(&endpoint.path, fs::Permissions::from_mode(0o600))?;
        endpoint.listener.set_nonblocking(true)?;
        Ok(endpoint)
    }

    fn accept(&self, wait: Duration) -> io::Result<Option<Stream>> {
        let deadline = Instant::now() + wait.min(Duration::from_secs(60));
        loop {
            match self.listener.accept() {
                Ok((socket, _)) => {
                    verify_peer(&socket)?;
                    socket.set_nonblocking(true)?;
                    return Ok(Some(Stream {
                        socket,
                        deadline: Instant::now() + REQUEST_TIMEOUT,
                    }));
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    if !wait_for(&self.listener, PollFlags::IN, deadline)? {
                        return Ok(None);
                    }
                }
                Err(error) => return Err(error),
            }
        }
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        if let Ok(metadata) = fs::symlink_metadata(&self.path)
            && metadata.file_type().is_socket()
            && file_id(&metadata) == self.socket_id
        {
            let _ = fs::remove_file(&self.path);
        }
        let _ = self.claim.unlock();
    }
}

fn client(install_dir: &Path, profile: &Path, suffix: &str) -> io::Result<Stream> {
    let path = endpoint_path(install_dir, profile, suffix, false)?;
    let metadata = fs::symlink_metadata(&path)?;
    if !metadata.file_type().is_socket() || !same_user(&metadata, 0o077) {
        return Err(private_endpoint());
    }
    let address = SocketAddrUnix::new(&path)?;
    let deadline = Instant::now() + CLIENT_TIMEOUT;
    let fd = loop {
        let fd = connecting_socket()?;
        match connect(&fd, &address) {
            Ok(()) => break fd,
            Err(Errno::INPROGRESS) => {
                if !wait_for(&fd, PollFlags::OUT, deadline)? {
                    return Err(io::Error::from(io::ErrorKind::TimedOut));
                }
                rustix::net::sockopt::socket_error(&fd)??;
                break fd;
            }
            Err(Errno::AGAIN | Errno::INTR) => {
                std::thread::sleep(remaining(deadline)?.min(Duration::from_millis(20)));
            }
            Err(error) => return Err(error.into()),
        }
    };
    let socket = UnixStream::from(fd);
    verify_peer(&socket)?;
    Ok(Stream { socket, deadline })
}

#[cfg(target_os = "linux")]
fn connecting_socket() -> io::Result<OwnedFd> {
    use rustix::net::{SocketFlags, socket_with};

    Ok(socket_with(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
        None,
    )?)
}

#[cfg(target_os = "macos")]
fn connecting_socket() -> io::Result<OwnedFd> {
    let fd = rustix::net::socket(AddressFamily::UNIX, SocketType::STREAM, None)?;
    rustix::io::fcntl_setfd(&fd, rustix::io::FdFlags::CLOEXEC)?;
    rustix::fs::fcntl_setfl(&fd, OFlags::NONBLOCK)?;
    Ok(fd)
}

fn endpoint_path(
    install_dir: &Path,
    profile: &Path,
    suffix: &str,
    create: bool,
) -> io::Result<PathBuf> {
    // A deterministic short path keeps the socket within Darwin's 104-byte address limit,
    // including when the client cannot see the desktop's XDG_RUNTIME_DIR or TMPDIR.
    let shared = fs::canonicalize("/tmp")?;
    let metadata = shared.metadata()?;
    if !metadata.is_dir()
        || metadata.uid() != 0
        || metadata.mode() & 0o022 != 0 && metadata.mode() & 0o1000 == 0
    {
        return Err(private_endpoint());
    }
    let directory = shared.join(format!("windowdock-{}", geteuid().as_raw()));
    if create {
        match DirBuilder::new().mode(0o700).create(&directory) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    let metadata = fs::symlink_metadata(&directory)?;
    if !metadata.is_dir() || !same_user(&metadata, 0o077) {
        return Err(private_endpoint());
    }
    let endpoint = profile_pipe_name(install_dir, profile)?;
    Ok(directory.join(format!("{endpoint}{suffix}")))
}

fn same_user(metadata: &Metadata, forbidden_permissions: u32) -> bool {
    metadata.uid() == geteuid().as_raw() && metadata.mode() & forbidden_permissions == 0
}

fn file_id(metadata: &Metadata) -> (u64, u64) {
    (metadata.dev(), metadata.ino())
}

fn claim_path(endpoint: &Path) -> PathBuf {
    let mut name = endpoint.as_os_str().to_os_string();
    name.push(".lock");
    name.into()
}

fn private_endpoint() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "WindowDock requires a private local endpoint and a same-user peer",
    )
}

fn verify_peer(socket: &UnixStream) -> io::Result<()> {
    if peer_uid(socket)? != geteuid().as_raw() {
        return Err(private_endpoint());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn peer_uid(socket: &UnixStream) -> io::Result<u32> {
    Ok(rustix::net::sockopt::socket_peercred(socket)?.uid.as_raw())
}

#[cfg(target_os = "macos")]
fn peer_uid(socket: &UnixStream) -> io::Result<u32> {
    use std::os::fd::AsRawFd as _;

    let (mut user, mut group) = (0, 0);
    // SAFETY: the connected socket stays open, and the two outputs match uid_t/gid_t.
    if unsafe { libc::getpeereid(socket.as_raw_fd(), &mut user, &mut group) } == 0 {
        Ok(user)
    } else {
        Err(io::Error::last_os_error())
    }
}

fn wait_for(fd: &impl AsFd, flags: PollFlags, deadline: Instant) -> io::Result<bool> {
    let mut fds = [PollFd::new(fd, flags)];
    loop {
        let Ok(time) = remaining(deadline) else {
            return Ok(false);
        };
        let timeout = Timespec {
            tv_sec: time.as_secs() as i64,
            tv_nsec: time.subsec_nanos().into(),
        };
        match poll(&mut fds, Some(&timeout)) {
            Ok(0) | Err(Errno::INTR) => continue,
            Ok(_) => return Ok(true),
            Err(error) => return Err(error.into()),
        }
    }
}

struct Stream {
    socket: UnixStream,
    deadline: Instant,
}

impl Stream {
    fn transfer(
        &mut self,
        ready: PollFlags,
        mut operation: impl FnMut(&mut UnixStream) -> io::Result<usize>,
    ) -> io::Result<usize> {
        // Darwin can reject socket timeout changes after a peer disconnects even while
        // unread bytes remain queued. Nonblocking I/O can drain them without changing options.
        loop {
            remaining(self.deadline)?;
            match operation(&mut self.socket) {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    // A hangup also wakes poll. Retry the operation to read queued bytes or EOF,
                    // or to report the socket's write error.
                    if !wait_for(&self.socket, ready, self.deadline)? {
                        return Err(io::Error::from(io::ErrorKind::TimedOut));
                    }
                }
                result => return result,
            }
        }
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.transfer(PollFlags::IN, |socket| socket.read(buf))
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.transfer(PollFlags::OUT, |socket| socket.write(buf))
    }

    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}

fn remaining(deadline: Instant) -> io::Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|time| !time.is_zero())
        .ok_or_else(|| io::Error::from(io::ErrorKind::TimedOut))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{HookDelivery, Outbox, Provider, Status, deliver_hook, session_key};

    #[test]
    fn response_bytes_can_be_read_after_the_peer_disconnects() {
        let (socket, mut peer) = UnixStream::pair().unwrap();
        socket.set_nonblocking(true).unwrap();
        peer.write_all(&2_u32.to_le_bytes()).unwrap();
        peer.write_all(b"[]").unwrap();
        drop(peer);
        let mut stream = Stream {
            socket,
            deadline: Instant::now() + REQUEST_TIMEOUT,
        };

        let mut size = [0; 4];
        let mut response = [0; 2];
        stream.read_exact(&mut size).unwrap();
        stream.read_exact(&mut response).unwrap();
        assert_eq!(u32::from_le_bytes(size), 2);
        assert_eq!(&response, b"[]");
        assert_eq!(stream.read(&mut response).unwrap(), 0);
    }

    #[test]
    fn partial_response_does_not_restart_the_request_deadline() {
        let (socket, mut peer) = UnixStream::pair().unwrap();
        socket.set_nonblocking(true).unwrap();
        peer.write_all(b"[").unwrap();
        let mut stream = Stream {
            socket,
            deadline: Instant::now() + Duration::from_millis(50),
        };

        let mut response = [0; 2];
        let failure = stream.read_exact(&mut response).unwrap_err();
        assert_eq!(failure.kind(), io::ErrorKind::TimedOut);
        peer.write_all(b"]").unwrap();
        assert_eq!(
            stream.read(&mut response).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
    }

    #[test]
    fn profile_scoped_round_trip_rejects_duplicate_listeners_and_recovers_stale_socket() {
        let directory = tempfile::tempdir().unwrap();
        let install = directory.path();
        let profile = install.join("profile");
        let other_profile = install.join("other");
        let signal = AgentSignal {
            agent_id: Some("example".to_owned()),
            handle: 10,
            status: Status::Waiting,
            provider: Some(Provider::Claude),
            session_key: Some(session_key(Provider::Claude, "portable-test")),
            ..AgentSignal::default()
        };
        let path = endpoint_path(install, &profile, "", true).unwrap();
        // A crash leaves the inode behind while the kernel closes the listener.
        drop(UnixListener::bind(&path).unwrap());
        let mut server = AgentServer::bind(install, &profile).unwrap();
        assert!(AgentServer::bind(install, &profile).is_err());
        let other = AgentServer::bind(install, &other_profile).unwrap();
        drop(other);
        assert_eq!(
            fs::symlink_metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        std::thread::scope(|scope| {
            let user = scope.spawn(|| send_signal(install, &profile, &signal).unwrap());
            let request = server.receive(Duration::from_secs(3)).unwrap().unwrap();
            assert_eq!(request.signal(), &signal);
            request.respond(true).unwrap();
            assert!(user.join().unwrap());
        });
        drop(server);
        assert!(!path.exists());
        assert_eq!(
            deliver_hook(install, &profile, &signal).unwrap(),
            HookDelivery::Queued
        );
        assert_eq!(
            Outbox::open(&profile)
                .unwrap()
                .read(current_ticks())
                .unwrap()
                .len(),
            1
        );
        fs::remove_file(claim_path(&path)).unwrap();
        fs::remove_file(claim_path(
            &endpoint_path(install, &other_profile, "", false).unwrap(),
        ))
        .unwrap();
    }

    #[test]
    fn context_socket_accepts_read_only_queries_separately() {
        let directory = tempfile::tempdir().unwrap();
        let install = directory.path();
        let profile = install.join("profile");
        let mut server = ContextServer::bind(install, &profile).unwrap();
        std::thread::scope(|scope| {
            let client =
                scope.spawn(|| query_context(install, &profile, ContextQuery::Workspaces).unwrap());
            server
                .serve_once(Duration::from_secs(3), |query| {
                    assert_eq!(query, ContextQuery::Workspaces);
                    Some("[]")
                })
                .unwrap();
            assert_eq!(client.join().unwrap().as_deref(), Some("[]"));
        });
        drop(server);
        fs::remove_file(claim_path(
            &endpoint_path(install, &profile, CONTEXT_SUFFIX, false).unwrap(),
        ))
        .unwrap();
    }
}
