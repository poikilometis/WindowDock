use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use uuid::Uuid;
use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_FLAG_DELETE_ON_CLOSE, FILE_FLAG_OPEN_REPARSE_POINT,
};

use crate::archive::{
    FileInventory, digest_file, open_plain, plain_path, read_file_bounded, valid_windows_name,
};
use crate::deployment::{Deployment, copy_durable, record_failure, resolve_profile, write_atomic};
use crate::portable::{installed_files, pin_installation, require_single_entry_point};
use crate::release::{
    ReleaseOffer, UpdateNotes, invalid, is_digest, package_version, write_verified_archive,
};
use crate::stage_verified;
use crate::win32::{self, LOCK_NAME};

const JOB_PREFIX: &str = ".windowdock-update-";
const WORKER: &str = "worker";
const ARCHIVE: &str = "release.zip";
const REQUEST: &str = "job.json";
const COMPLETED: &str = "complete";
const EXECUTABLE: &str = "WindowDock.exe";

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct JobRequest {
    process_id: u32,
    started_at: i64,
    executable: String,
    profile: PathBuf,
    language: Option<String>,
    digest: String,
    notes: UpdateNotes,
}

impl JobRequest {
    fn valid(&self) -> bool {
        self.process_id > 0
            && self.started_at > 0
            && valid_windows_name(&self.executable)
            && self.executable.to_ascii_lowercase().ends_with(".exe")
            && self.profile.is_absolute()
            && is_digest(&self.digest)
            && self.notes.valid()
            && self.language.as_deref().is_none_or(|language| {
                language.len() <= 64
                    && language
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            })
    }

    fn restart(&self, root: &Path) -> io::Result<Child> {
        let mut command = Command::new(root.join(&self.executable));
        command
            .current_dir(root)
            .arg("--data-dir")
            .arg(&self.profile)
            .arg("--update-restart");
        if let Some(language) = self
            .language
            .as_deref()
            .filter(|language| !language.is_empty())
        {
            command.arg("--language").arg(language);
        }
        command.spawn()
    }
}

/// A checked update job waiting for the running window to flush and close.
#[derive(Debug)]
pub struct PreparedUpdate {
    root: PathBuf,
    job: PathBuf,
    started: bool,
}

impl PreparedUpdate {
    pub fn path(&self) -> &Path {
        &self.job
    }

    /// Start the independent worker. The caller should close normally after success.
    pub fn start(mut self) -> io::Result<u32> {
        let folder = self.job.join(WORKER);
        let worker = Command::new(folder.join(EXECUTABLE))
            .current_dir(&folder)
            .arg("--apply-update")
            .spawn()?;
        self.started = true;
        Ok(worker.id())
    }
}

impl Drop for PreparedUpdate {
    fn drop(&mut self) {
        if !self.started {
            let _ = remove_job(&self.root, &self.job);
        }
    }
}

/// Prepare the running Rust portable installation from an already downloaded archive.
pub fn prepare_update_from(
    offer: &ReleaseOffer,
    profile: &Path,
    language: Option<&str>,
    archive: &Path,
    checksum: &str,
) -> io::Result<PreparedUpdate> {
    prepare_job(offer, profile, language, |path| {
        write_verified_archive(open_plain(archive)?, path, offer, checksum)
    })
}

/// Download and prepare an update in the running portable installation.
pub fn prepare_update(
    offer: &ReleaseOffer,
    profile: &Path,
    language: Option<&str>,
) -> io::Result<PreparedUpdate> {
    prepare_job(offer, profile, language, |path| {
        crate::download_release(offer, path)
    })
}

fn prepare_job(
    offer: &ReleaseOffer,
    profile: &Path,
    language: Option<&str>,
    fetch: impl FnOnce(&Path) -> io::Result<String>,
) -> io::Result<PreparedUpdate> {
    offer.validate()?;
    let (root, executable, _pins) = pin_installation(&std::env::current_exe()?)?;
    let exe = root.join(&executable);
    if win32::in_progress(&exe) {
        return Err(io::Error::other("WindowDock is already updating."));
    }
    verify_update_target(&root, &executable, &offer.notes.version)?;
    let profile = resolve_profile(&std::path::absolute(profile)?)?;
    let mut request = JobRequest {
        process_id: std::process::id(),
        started_at: win32::current_process_start()?,
        executable: executable
            .into_os_string()
            .into_string()
            .expect("validated executable name"),
        profile,
        language: language.map(str::to_owned),
        digest: "0".repeat(64),
        notes: offer.notes.clone(),
    };
    if !request.valid() {
        return Err(invalid("The WindowDock update request is invalid."));
    }
    let job = root.join(format!("{JOB_PREFIX}{}", Uuid::new_v4().simple()));
    fs::create_dir(&job)?;
    let prepared = PreparedUpdate {
        root,
        job,
        started: false,
    };
    request.digest = fetch(&prepared.job.join(ARCHIVE))?;
    if !is_digest(&request.digest) {
        return Err(invalid("The fetched update has no valid checksum."));
    }
    let worker = prepared.job.join(WORKER);
    fs::create_dir(&worker)?;
    copy_durable(&exe, &worker.join(EXECUTABLE))?;
    write_atomic(&prepared.job.join(REQUEST), &serde_json::to_vec(&request)?)?;
    Ok(prepared)
}

pub fn apply_current_worker() -> io::Result<u8> {
    let exe = std::env::current_exe()?;
    let Some(worker) = exe
        .parent()
        .filter(|worker| worker.file_name().is_some_and(|name| name == WORKER))
    else {
        return Ok(2);
    };
    let Some(job) = worker.parent().filter(|path| is_job(path)) else {
        return Ok(2);
    };
    let root = job
        .parent()
        .ok_or_else(|| invalid("The portable update workspace is invalid."))?;
    let _job_pin = win32::pin_directory(job)?;
    let _worker_pin = win32::pin_directory(worker)?;
    let request: JobRequest =
        serde_json::from_slice(&read_file_bounded(&job.join(REQUEST), 512 * 1024)?)?;
    if !request.valid() {
        return Ok(2);
    }
    apply_worker(root, job, &exe, request)
}

fn apply_worker(root: &Path, job: &Path, worker_exe: &Path, request: JobRequest) -> io::Result<u8> {
    let (root, executable_name, _pins) = pin_installation(&root.join(&request.executable))?;
    let root = root.as_path();
    let _lock = install_lock(root)?;
    let executable = root.join(&executable_name);
    let inventory = verify_update_target(root, &executable_name, &request.notes.version)?;
    if !digest_file(worker_exe)?.eq_ignore_ascii_case(&inventory.executable_sha256) {
        return Err(invalid(
            "The update worker belongs to a different WindowDock installation.",
        ));
    }
    let installed = installed_files(&inventory, &executable_name)?;
    if let Err(error) = win32::wait_old_process(
        request.process_id,
        request.started_at,
        &executable,
        Duration::from_secs(30),
    ) {
        let _ = record_failure(&request.profile, &error.to_string());
        complete(job);
        return Ok(1);
    }

    let mut transaction = None;
    let mut replacement = None;
    let apply = (|| {
        let staged = stage_verified(&job.join(ARCHIVE), &job.join("incoming"), &request.digest)?;
        staged.verify_rust_build(&request.notes.version)?;
        let deployment = Deployment::prepare(
            root,
            &request.profile,
            job,
            &request.executable,
            &staged,
            &installed,
        )?;
        transaction = Some(deployment);
        transaction
            .as_mut()
            .expect("deployment has been prepared")
            .deploy(&request.notes)?;
        let child = request.restart(root)?;
        replacement = Some(child);
        win32::wait_ready(
            replacement.as_mut().expect("replacement has started"),
            Duration::from_secs(20),
        )?;
        Ok::<(), io::Error>(())
    })();

    if let Err(error) = apply {
        let mut failure = error.to_string();
        if let Some(child) = replacement.as_mut()
            && let Err(error) = stop_replacement(child)
        {
            failure.push_str(&format!("\n{error}"));
            let _ = record_failure(&request.profile, &failure);
            return Ok(1);
        }
        if let Some(transaction) = transaction
            && let Err(error) = transaction.rollback()
        {
            failure.push_str(&format!(
                "\nThe previous program could not be completely restored. {error}"
            ));
            let _ = record_failure(&request.profile, &failure);
            return Ok(1);
        }
        let _ = record_failure(&request.profile, &failure);
        request.restart(root)?;
        complete(job);
        return Ok(1);
    }

    complete(job);
    Ok(0)
}

fn verify_update_target(
    root: &Path,
    executable: &Path,
    version: &str,
) -> io::Result<FileInventory> {
    let inventory = FileInventory::read(root)?;
    if inventory.runtime.as_deref() != Some("rust") {
        return Err(invalid(
            "The update target must be an extracted Rust package.",
        ));
    }
    require_single_entry_point(root, executable)?;
    inventory.paths()?;
    let executable = root.join(executable);
    if !digest_file(&executable)?.eq_ignore_ascii_case(&inventory.executable_sha256) {
        return Err(invalid(
            "The installed WindowDock executable differs from its inventory.",
        ));
    }
    let current = package_version(&win32::product_version(&executable)?);
    if !current
        .zip(package_version(version))
        .is_some_and(|(current, update)| current <= update)
    {
        return Err(invalid(
            "The update would downgrade the current installation.",
        ));
    }
    Ok(inventory)
}

fn stop_replacement(child: &mut Child) -> io::Result<()> {
    if child.try_wait()?.is_some() {
        return Ok(());
    }
    if !win32::close_replacement_window(child.id()) {
        return Err(io::Error::other(
            "The replacement is still running. Its recovery files were preserved.",
        ));
    }
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if child.try_wait()?.is_some() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(io::Error::other(
        "The replacement did not close. Its recovery files were preserved.",
    ))
}

pub(crate) fn install_lock(root: &Path) -> io::Result<File> {
    let path = root.join(LOCK_NAME);
    plain_path(&path, false)?;
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .access_mode(GENERIC_READ | GENERIC_WRITE | DELETE)
        .share_mode(0)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

fn complete(job: &Path) {
    let marker = job.join(COMPLETED);
    let _ = OpenOptions::new().write(true).create_new(true).open(marker);
}

pub fn clean_completed_jobs(executable: &Path) -> io::Result<usize> {
    let Some(root) = executable.parent() else {
        return Ok(0);
    };
    if win32::in_progress(executable) {
        return Ok(0);
    }
    let root = root.canonicalize()?;
    let mut count = 0;
    for entry in root.read_dir()? {
        let job = entry?.path();
        if is_job(&job)
            && plain_path(&job, true).unwrap_or(false)
            && plain_path(&job.join(COMPLETED), false).unwrap_or(false)
            && remove_job(&root, &job).is_ok()
        {
            count += 1;
        }
    }
    Ok(count)
}

fn is_job(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix(JOB_PREFIX))
        .is_some_and(|id| id.len() == 32 && Uuid::try_parse(id).is_ok())
}

fn remove_job(root: &Path, path: &Path) -> io::Result<()> {
    if !is_job(path) || !plain_path(path, true)? {
        return Err(invalid("Only a WindowDock update job can be removed."));
    }
    let path = path.canonicalize()?;
    if path.parent() != Some(root) {
        return Err(invalid("The update job is outside its installation."));
    }
    fs::remove_dir_all(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_workers_and_rust_share_the_installation_lock() {
        let fixture = tempfile::tempdir().unwrap();
        let exe = fixture.path().join(EXECUTABLE);
        assert!(!win32::in_progress(&exe));
        let lock = install_lock(fixture.path()).unwrap();
        assert!(win32::in_progress(&exe));
        assert!(install_lock(fixture.path()).is_err());
        drop(lock);
        assert!(!win32::in_progress(&exe));
        assert!(!fixture.path().join(LOCK_NAME).exists());
    }
}
