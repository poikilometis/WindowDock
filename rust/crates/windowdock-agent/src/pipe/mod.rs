use std::io::{self, Read, Write};
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
use std::path::Path;
use std::ptr;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED,
    ERROR_PIPE_NOT_CONNECTED, ERROR_SEM_TIMEOUT, GENERIC_READ, GENERIC_WRITE, HANDLE,
    INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, OPEN_EXISTING,
    PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT, WaitNamedPipeW,
};

use crate::{
    AgentSignal, MAX_SIGNAL_BYTES, Outbox, current_ticks, encode_frame, profile_pipe_name,
    read_frame,
};

mod context;
mod overlapped;
mod security;

pub use context::{ContextQuery, ContextServer, query_context};

use overlapped::{Stream, complete, remaining_millis};
use security::Identity;

const CLIENT_TIMEOUT: Duration = Duration::from_millis(1800);
const REQUEST_TIMEOUT: Duration = Duration::from_millis(1400);
const PARALLEL_READERS: usize = 4;
// Every reader can hold an accepted connection and a replacement listener at once.
const SERVER_INSTANCES: u32 = 2 * PARALLEL_READERS as u32;

/// A v1 listener scoped to one installation and data profile on this Windows account.
pub struct PipeServer {
    listener: Listener,
}

struct Listener {
    path: Vec<u16>,
    identity: Identity,
    listening: OwnedHandle,
}

impl PipeServer {
    pub fn bind(install_dir: &Path, profile: &Path) -> io::Result<Self> {
        Ok(Self {
            listener: Listener::bind(install_dir, profile, "")?,
        })
    }

    /// Reserve one profile pipe and create four independent readers for the same endpoint.
    pub fn bind_parallel(install_dir: &Path, profile: &Path) -> io::Result<Vec<Self>> {
        let first = Self::bind(install_dir, profile)?;
        let mut readers = Vec::with_capacity(PARALLEL_READERS);
        for _ in 1..PARALLEL_READERS {
            let listener = &first.listener;
            readers.push(Self {
                listener: Listener {
                    path: listener.path.clone(),
                    identity: listener.identity.clone(),
                    listening: create_instance(&listener.path, &listener.identity, false)?,
                },
            });
        }
        readers.push(first);
        Ok(readers)
    }

    /// Waits for one connection, then reads a bounded request. Run this off the UI thread.
    /// A valid request owns the accepted instance until it replies or is dropped.
    pub fn receive(&mut self, connect_timeout: Duration) -> io::Result<Option<PipeRequest>> {
        let Some((connection, deadline)) = self.listener.accept(connect_timeout)? else {
            return Ok(None);
        };
        let mut stream = Stream {
            handle: &connection,
            deadline,
        };
        match read_frame(&mut stream, current_ticks()) {
            Ok(signal) => Ok(Some(PipeRequest {
                connection,
                deadline,
                signal,
            })),
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                stream.write_all(&[0])?;
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }
}

impl Listener {
    fn bind(install_dir: &Path, profile: &Path, suffix: &str) -> io::Result<Self> {
        let path = pipe_path(install_dir, profile, suffix)?;
        let identity = Identity::current()?;
        let listening = create_instance(&path, &identity, true)?;
        Ok(Self {
            path,
            identity,
            listening,
        })
    }

    fn accept(&mut self, connect_timeout: Duration) -> io::Result<Option<(OwnedHandle, Instant)>> {
        let deadline = Instant::now() + connect_timeout.min(Duration::from_secs(60));
        let handle = self.listening.as_raw_handle();
        let result = complete(&self.listening, deadline, |operation| {
            // SAFETY: listening is an overlapped named-pipe instance and complete keeps the operation alive.
            unsafe { ConnectNamedPipe(handle, operation) }
        });
        if let Err(error) = result {
            match error.raw_os_error().map(|code| code as u32) {
                Some(ERROR_PIPE_CONNECTED) => {}
                Some(ERROR_NO_DATA | ERROR_PIPE_NOT_CONNECTED) => {
                    disconnect(&self.listening);
                    return Ok(None);
                }
                _ if error.kind() == io::ErrorKind::TimedOut => return Ok(None),
                _ => return Err(error),
            }
        }

        let deadline = Instant::now() + REQUEST_TIMEOUT;
        let replacement = match create_instance(&self.path, &self.identity, false) {
            Ok(replacement) => replacement,
            Err(error) => {
                disconnect(&self.listening);
                return Err(error);
            }
        };
        let connection = std::mem::replace(&mut self.listening, replacement);
        self.identity.verify_client(&connection)?;
        Ok(Some((connection, deadline)))
    }
}

pub struct PipeRequest {
    connection: OwnedHandle,
    deadline: Instant,
    signal: AgentSignal,
}

impl PipeRequest {
    pub fn signal(&self) -> &AgentSignal {
        &self.signal
    }
    pub fn take_signal(&mut self) -> AgentSignal {
        std::mem::take(&mut self.signal)
    }

    /// Writes the v1 acknowledgement. Dropping the request closes the connection.
    pub fn respond(self, accepted: bool) -> io::Result<()> {
        Stream {
            handle: &self.connection,
            deadline: self.deadline,
        }
        .write_all(&[u8::from(accepted)])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookDelivery {
    Delivered,
    Unmatched,
    Queued,
}

/// Sends one event and waits for the application's v1 acknowledgement.
pub fn send_signal(install_dir: &Path, profile: &Path, signal: &AgentSignal) -> io::Result<bool> {
    let data = encode_frame(signal, current_ticks())?;
    with_client(install_dir, profile, "", |stream| {
        stream.write_all(&data)?;
        let mut response = [0];
        stream.read_exact(&mut response)?;
        Ok(response[0] == 1)
    })
}

fn with_client<T>(
    install_dir: &Path,
    profile: &Path,
    suffix: &str,
    request: impl FnOnce(&mut Stream<'_>) -> io::Result<T>,
) -> io::Result<T> {
    let path = pipe_path(install_dir, profile, suffix)?;
    let identity = Identity::current()?;
    let deadline = Instant::now() + CLIENT_TIMEOUT;
    let pipe = connect_client(&path, deadline)?;
    identity.verify_server(&pipe)?;
    let mut stream = Stream {
        handle: &pipe,
        deadline,
    };
    request(&mut stream)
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

fn pipe_path(install_dir: &Path, profile: &Path, suffix: &str) -> io::Result<Vec<u16>> {
    let name = profile_pipe_name(install_dir, profile)?;
    Ok(format!(r"\\.\pipe\{name}{suffix}")
        .encode_utf16()
        .chain([0])
        .collect())
}

fn create_instance(path: &[u16], identity: &Identity, first: bool) -> io::Result<OwnedHandle> {
    let security = identity.descriptor()?;
    let attributes = security.security_attributes();
    let mut access = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
    if first {
        access |= FILE_FLAG_FIRST_PIPE_INSTANCE;
    }
    // SAFETY: the name is NUL-terminated and the security descriptor is live for this call.
    owned_handle(unsafe {
        CreateNamedPipeW(
            path.as_ptr(),
            access,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            SERVER_INSTANCES,
            512,
            (MAX_SIGNAL_BYTES + 4) as u32,
            100,
            &attributes,
        )
    })
}

fn disconnect(pipe: &OwnedHandle) {
    // SAFETY: this is a live server handle with no pending OVERLAPPED operation.
    unsafe { DisconnectNamedPipe(pipe.as_raw_handle()) };
}

fn connect_client(path: &[u16], deadline: Instant) -> io::Result<OwnedHandle> {
    loop {
        // SAFETY: the path names a local pipe and the call creates a noninheritable handle.
        let pipe = unsafe {
            CreateFileW(
                path.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                ptr::null_mut(),
            )
        };
        if pipe != INVALID_HANDLE_VALUE {
            return owned_handle(pipe);
        }
        let error = io::Error::last_os_error();
        let remaining = remaining_millis(deadline);
        if remaining == 0 {
            return Err(io::Error::from(io::ErrorKind::TimedOut));
        }
        if win_error(&error, ERROR_FILE_NOT_FOUND) {
            std::thread::sleep(Duration::from_millis(u64::from(remaining.min(20))));
            continue;
        }
        if !win_error(&error, ERROR_PIPE_BUSY) {
            return Err(error);
        }
        // SAFETY: path is a NUL-terminated local pipe name and the wait has a nonzero deadline.
        if unsafe { WaitNamedPipeW(path.as_ptr(), remaining) } != 0 {
            continue;
        }
        let error = io::Error::last_os_error();
        if win_error(&error, ERROR_SEM_TIMEOUT) {
            return Err(io::Error::from(io::ErrorKind::TimedOut));
        }
        if !win_error(&error, ERROR_FILE_NOT_FOUND) {
            return Err(error);
        }
    }
}

fn win_error(error: &io::Error, code: u32) -> bool {
    error.raw_os_error() == Some(code as i32)
}

fn owned_handle(handle: HANDLE) -> io::Result<OwnedHandle> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: successful calls to the private handle factories transfer unique ownership.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}
