use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::disk::{
    absolute_path, atomic_json, directory_identity, plain_directory, plain_file, read_bounded,
};
use crate::signal::{TICKS_PER_DAY, hash_hex, system_time_ticks};
use crate::{
    AgentSignal, DirectoryHint, Inbox, InboxContext, InboxMode, Provider, Status,
    valid_event_ticks, valid_session_key,
};

pub const OUTBOX_DIRECTORY: &str = "agent-outbox";
pub const MAX_OUTBOX_ENTRIES: usize = 250;
const MAX_OUTBOX_BYTES: u64 = 16_384;
const RETENTION: i64 = 7 * TICKS_PER_DAY;

#[derive(Clone, Debug)]
pub struct OutboxItem {
    file: PathBuf,
    pub signal: AgentSignal,
    pub directory: Option<DirectoryHint>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Metadata {
    provider: Provider,
    session_key: String,
    status: Status,
    event_utc_ticks: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    directory_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    directory_label: Option<String>,
    // Older entries use an actual path. Convert it to a hint and never write it back.
    #[serde(skip_serializing)]
    directory: Option<String>,
}

impl Metadata {
    fn is_valid(&self, now: i64) -> bool {
        self.status.goes_in_inbox()
            && self.event_utc_ticks > now.saturating_sub(RETENTION)
            && self.event_utc_ticks > 0
            && valid_event_ticks(self.event_utc_ticks, now)
            && valid_session_key(&self.session_key, self.provider)
    }

    fn into_item(self, file: PathBuf) -> OutboxItem {
        let directory = self
            .directory_key
            .as_deref()
            .and_then(|key| DirectoryHint::from_metadata(key, self.directory_label.as_deref()))
            .or_else(|| self.directory.as_deref().and_then(DirectoryHint::from_path));
        let signal = AgentSignal {
            provider: Some(self.provider),
            session_key: Some(self.session_key),
            status: self.status,
            event_utc_ticks: self.event_utc_ticks,
            ..AgentSignal::default()
        };
        OutboxItem {
            file,
            signal,
            directory,
        }
    }
}

pub struct Outbox {
    profile: PathBuf,
    directory: PathBuf,
}

impl Outbox {
    pub fn open(profile: &Path) -> io::Result<Self> {
        let profile = absolute_path(profile)?;
        let directory = profile.join(OUTBOX_DIRECTORY);
        Ok(Self { profile, directory })
    }

    /// Stores only notification metadata when the running app cannot be reached.
    pub fn enqueue(&self, signal: &AgentSignal, now: i64) -> io::Result<bool> {
        let (Some(provider), Some(session_key)) = (signal.provider, &signal.session_key) else {
            return Ok(false);
        };
        if signal.test_id.is_some() || !valid_event_ticks(signal.event_utc_ticks, now) {
            return Ok(false);
        }
        let hint = signal
            .directory
            .as_deref()
            .and_then(DirectoryHint::from_path);
        let entry = Metadata {
            provider,
            session_key: session_key.clone(),
            status: signal.status,
            event_utc_ticks: if signal.event_utc_ticks > 0 {
                signal.event_utc_ticks
            } else {
                now
            },
            directory_key: hint.as_ref().map(|hint| hint.key().to_owned()),
            directory_label: hint
                .as_ref()
                .and_then(DirectoryHint::label)
                .map(str::to_owned),
            directory: None,
        };
        if !entry.is_valid(now) {
            return Ok(false);
        }
        plain_directory(&self.profile, true)?;
        plain_directory(&self.directory, true)?;
        let _guard = QueueLock::acquire(self)?;
        let identity = format!(
            "{}:{}:{}",
            entry.session_key, entry.status, entry.event_utc_ticks
        );
        let digest = hash_hex(identity.as_bytes());
        let path = self.directory.join(format!("{}.json", &digest[..32]));
        if plain_file(&path)?.is_some() {
            return Ok(true);
        }
        self.retain_files(now, MAX_OUTBOX_ENTRIES - 1)?;
        atomic_json(&path, &entry)?;
        Ok(true)
    }

    pub fn read(&self, now: i64) -> io::Result<Vec<OutboxItem>> {
        if !plain_directory(&self.profile, false)? || !plain_directory(&self.directory, false)? {
            return Ok(Vec::new());
        }
        let _guard = QueueLock::acquire(self)?;
        let mut items = Vec::new();
        for path in self.retain_files(now, MAX_OUTBOX_ENTRIES)? {
            let bytes = match read_bounded(&path, MAX_OUTBOX_BYTES) {
                Ok(Some(bytes)) => bytes,
                Ok(None) => continue,
                Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                    delete_plain(&path)?;
                    continue;
                }
                Err(_) => continue,
            };
            let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
            match serde_json::from_slice::<Metadata>(bytes) {
                Ok(entry) if entry.is_valid(now) => items.push(entry.into_item(path)),
                _ => delete_plain(&path)?,
            }
        }
        items.sort_by(|first, second| {
            first
                .signal
                .event_utc_ticks
                .cmp(&second.signal.event_utc_ticks)
                .then_with(|| first.file.cmp(&second.file))
        });
        Ok(items)
    }

    /// Call after committing the events to durable inbox storage.
    pub fn acknowledge(&self, items: &[OutboxItem]) -> io::Result<()> {
        if items.is_empty()
            || !plain_directory(&self.profile, false)?
            || !plain_directory(&self.directory, false)?
        {
            return Ok(());
        }
        let _guard = QueueLock::acquire(self)?;
        let identity = directory_identity(&self.directory);
        for item in items {
            if item.file.parent().map(directory_identity).as_ref() == Some(&identity)
                && is_entry_file(&item.file)
            {
                delete_plain(&item.file)?;
            }
        }
        Ok(())
    }

    /// Replays undelivered notifications indirectly through a durable inbox write.
    pub fn replay(&self, inbox: &mut Inbox, now: i64) -> io::Result<usize> {
        self.replay_with(inbox, now, |inbox, item, now| {
            let Some(key) = &item.signal.session_key else {
                return Ok(false);
            };
            let context = InboxContext {
                directory_hint: item.directory.as_ref(),
                ..InboxContext::default()
            };
            Ok(inbox
                .record(key, &item.signal, context, now, InboxMode::Replay)
                .is_some())
        })
    }

    /// Lets the workspace resolve an event to a live panel before committing it.
    /// The callback returns `Ok(false)` for events already present in the inbox.
    pub fn replay_with(
        &self,
        inbox: &mut Inbox,
        now: i64,
        mut record: impl FnMut(&mut Inbox, &OutboxItem, i64) -> io::Result<bool>,
    ) -> io::Result<usize> {
        if directory_identity(&self.profile) != directory_identity(inbox.profile()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "An agent outbox can only replay into its own profile",
            ));
        }
        let items = self.read(now)?;
        let mut recorded = 0;
        for item in &items {
            if record(inbox, item, now)? {
                recorded += 1;
            }
        }
        inbox.flush()?;
        self.acknowledge(&items)?;
        Ok(recorded)
    }

    fn retain_files(&self, now: i64, limit: usize) -> io::Result<Vec<PathBuf>> {
        let mut newest = BinaryHeap::with_capacity(limit + 1);
        for result in fs::read_dir(&self.directory)? {
            let Ok(entry) = result else { continue };
            let path = entry.path();
            if !is_entry_file(&path) {
                continue;
            }
            let Ok(Some(metadata)) = plain_file(&path) else {
                continue;
            };
            let Ok(modified) = metadata.modified() else {
                continue;
            };
            let ticks = system_time_ticks(modified);
            if metadata.len() > MAX_OUTBOX_BYTES || ticks < now.saturating_sub(RETENTION) {
                delete_plain(&path)?;
            } else {
                newest.push(Reverse((ticks, path)));
                if newest.len() > limit
                    && let Some(Reverse((_, older))) = newest.pop()
                {
                    delete_plain(&older)?;
                }
            }
        }
        Ok(newest.into_iter().map(|Reverse((_, path))| path).collect())
    }
}

fn is_entry_file(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        && path
            .file_stem()
            .and_then(|value| value.to_str())
            .is_some_and(|name| {
                name.len() == 32 && name.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
}

fn delete_plain(path: &Path) -> io::Result<()> {
    if let Ok(Some(_)) = plain_file(path) {
        match fs::remove_file(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    } else {
        Ok(())
    }
}

#[cfg(windows)]
struct QueueLock(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl QueueLock {
    fn acquire(outbox: &Outbox) -> io::Result<Self> {
        use std::ptr;
        use windows_sys::Win32::Foundation::{
            CloseHandle, WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT,
        };
        use windows_sys::Win32::System::Threading::{CreateMutexW, WaitForSingleObject};

        let identity = hash_hex(directory_identity(&outbox.profile).as_bytes());
        let name: Vec<_> = format!("Local\\WindowDock.Outbox.{}", &identity[..24])
            .encode_utf16()
            .chain([0])
            .collect();
        // SAFETY: name is a NUL-terminated UTF-16 buffer for the duration of the call.
        let mutex = unsafe { CreateMutexW(ptr::null(), 0, name.as_ptr()) };
        if mutex.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: mutex is a valid handle owned by this scope.
        match unsafe { WaitForSingleObject(mutex, 120) } {
            WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(Self(mutex)),
            code => {
                let error = if code == WAIT_TIMEOUT {
                    io::Error::from(io::ErrorKind::TimedOut)
                } else {
                    io::Error::last_os_error()
                };
                // SAFETY: acquisition failed and the new handle has not been shared.
                unsafe { CloseHandle(mutex) };
                Err(error)
            }
        }
    }
}

#[cfg(windows)]
impl Drop for QueueLock {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::ReleaseMutex;

        // SAFETY: the guard cannot leave this thread, and owns the acquired mutex handle.
        unsafe {
            ReleaseMutex(self.0);
            CloseHandle(self.0);
        }
    }
}

#[cfg(not(windows))]
struct QueueLock {
    _file: fs::File,
}

#[cfg(not(windows))]
impl QueueLock {
    fn acquire(outbox: &Outbox) -> io::Result<Self> {
        use std::fs::TryLockError;
        use std::time::{Duration, Instant};

        let path = outbox.directory.join(".queue.lock");
        plain_file(&path)?;
        let file = fs::File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        let until = Instant::now() + Duration::from_millis(120);
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Self { _file: file }),
                Err(TryLockError::WouldBlock) if Instant::now() < until => {
                    std::thread::sleep(Duration::from_millis(5))
                }
                Err(TryLockError::WouldBlock) => {
                    return Err(io::Error::from(io::ErrorKind::TimedOut));
                }
                Err(TryLockError::Error(error)) => return Err(error),
            }
        }
    }
}
