use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, BufWriter, ErrorKind, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use windows_sys::Win32::Foundation::ERROR_INVALID_PARAMETER;
use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, INFINITE};

use crate::backend::RecoveryWindow;
use crate::native::ProcessHandle;

const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
const JOURNAL_PREFIX: &str = "native-session-";

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
struct HostIdentity {
    pid: u32,
    start_ticks: u64,
    nonce: u64,
}

#[derive(Deserialize, Serialize)]
struct Journal {
    host: HostIdentity,
    windows: Vec<RecoveryWindow>,
}

impl HostIdentity {
    fn file_name(self) -> String {
        format!(
            "{JOURNAL_PREFIX}{}-{}-{}.json",
            self.pid, self.start_ticks, self.nonce
        )
    }

    fn open(self) -> io::Result<Option<ProcessHandle>> {
        if self.pid == 0 || self.start_ticks == 0 {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "The recovery journal has no host identity.",
            ));
        }
        match ProcessHandle::open_for_wait(self.pid) {
            Ok(process) if process.start_ticks()? == self.start_ticks => Ok(Some(process)),
            Ok(_) => Ok(None),
            Err(error) if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) => Ok(None),
            Err(error) => Err(error),
        }
    }
}

pub(crate) struct Guardian {
    path: PathBuf,
    host: HostIdentity,
    worker: Option<Child>,
}

impl Guardian {
    pub(crate) fn new(profile: &Path) -> io::Result<Self> {
        fs::create_dir_all(profile)?;
        let profile = profile.canonicalize()?;
        if let Err(error) = recover_orphans(&profile) {
            eprintln!("WindowDock window recovery: {error}");
        }
        let pid = std::process::id();
        let start_ticks = ProcessHandle::open(pid)?.start_ticks()?;
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos() as u64;
        let host = HostIdentity {
            pid,
            start_ticks,
            nonce,
        };
        Ok(Self {
            path: profile.join(host.file_name()),
            host,
            worker: None,
        })
    }

    pub(crate) fn save(&mut self, windows: Vec<RecoveryWindow>) -> io::Result<()> {
        if windows.is_empty() {
            return remove_if_present(&self.path);
        }
        let journal = Journal {
            host: self.host,
            windows,
        };
        let pending = self.path.with_extension("json.new");
        let outcome = (|| {
            let file = OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .open(&pending)?;
            let mut writer = BufWriter::new(file);
            serde_json::to_writer(&mut writer, &journal).map_err(io::Error::other)?;
            writer.flush()?;
            if writer.get_ref().metadata()?.len() > MAX_FILE_BYTES {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "The native window recovery journal is too large.",
                ));
            }
            writer.get_ref().sync_all()?;
            drop(writer);
            fs::rename(&pending, &self.path)
        })();
        if outcome.is_err() {
            let _ = remove_if_present(&pending);
        }
        outcome?;

        if let Some(worker) = &mut self.worker
            && worker.try_wait()?.is_none()
        {
            return Ok(());
        }
        self.worker = Some(
            Command::new(std::env::current_exe()?)
                .arg("--native-guard")
                .arg(&self.path)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()?,
        );
        Ok(())
    }
}

/// Wait for the process identified by the journal, then restore its original native windows.
pub fn run_guardian(path: &Path) -> io::Result<()> {
    let Some(journal) = read_journal(path)? else {
        return Ok(());
    };
    if let Some(host) = journal.host.open()? {
        host.wait(INFINITE)?;
    }
    let mut last_error = None;
    for attempt in 0..5 {
        match restore_journal(path, journal.host) {
            Ok(_) => return Ok(()),
            Err(error) => last_error = Some(error),
        }
        if attempt != 4 {
            thread::sleep(Duration::from_millis(350));
        }
    }
    Err(last_error.expect("a restore attempt failed"))
}

/// Restore journals left by an earlier crash. Journals belonging to live hosts are skipped.
pub fn recover_orphans(profile: &Path) -> io::Result<usize> {
    let mut restored = 0;
    let mut first_error = None;
    for entry in fs::read_dir(profile)? {
        let entry = entry?;
        let name = entry.file_name();
        if !name
            .to_str()
            .is_some_and(|name| name.starts_with(JOURNAL_PREFIX) && name.ends_with(".json"))
            || !entry.file_type()?.is_file()
        {
            continue;
        }
        let result = (|| {
            let path = entry.path();
            let Some(journal) = read_journal(&path)? else {
                return Ok(0);
            };
            if let Some(host) = journal.host.open()?
                && !host.wait(0)?
            {
                return Ok(0);
            }
            restore_journal(&path, journal.host)
        })();
        match result {
            Ok(count) => restored += count,
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
    }
    first_error.map_or(Ok(restored), Err)
}

fn read_journal(path: &Path) -> io::Result<Option<Journal>> {
    let file = match File::open(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        result => result?,
    };
    if file.metadata()?.len() > MAX_FILE_BYTES {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "The native recovery journal is too large.",
        ));
    }
    let journal: Journal = serde_json::from_reader(BufReader::new(file.take(MAX_FILE_BYTES)))
        .map_err(|error| io::Error::new(ErrorKind::InvalidData, error))?;
    if !path
        .file_name()
        .is_some_and(|name| name == journal.host.file_name().as_str())
    {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "The journal name does not match its window host.",
        ));
    }
    Ok(Some(journal))
}

fn restore_journal(path: &Path, host: HostIdentity) -> io::Result<usize> {
    let Some(journal) = read_journal(path)? else {
        return Ok(0);
    };
    if journal.host != host {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "The window recovery journal changed unexpectedly.",
        ));
    }
    let mut restored = 0;
    let mut first_error = None;
    for window in &journal.windows {
        match window.restore_if_present() {
            Ok(true) => restored += 1,
            Ok(false) => (),
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
    }
    if let Some(error) = first_error {
        return Err(error);
    }
    remove_if_present(path)?;
    Ok(restored)
}

fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        result => result,
    }
}
