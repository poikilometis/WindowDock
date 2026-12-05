use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::model::{DEFAULT_WORKSPACE_NAME, GROUPS_VERSION, SETTINGS_VERSION};
use crate::{Groups, Profile, Settings, new_id};

mod transaction;
use transaction::Previous;

pub(crate) const MAX_DOCUMENT_BYTES: u64 = 32 * 1024 * 1024;
pub(crate) const SETTINGS_FILE: &str = "settings.json";
pub(crate) const GROUPS_FILE: &str = "groups.json";
pub(crate) const SAVE_JOURNAL: &str = ".windowdock-profile-save.json";

#[derive(Debug)]
pub struct LoadedProfile {
    pub profile: Profile,
    pub warnings: Vec<ProfileWarning>,
}

#[derive(Debug)]
pub struct ProfileWarning {
    pub primary: PathBuf,
    pub recovered_from: PathBuf,
    pub cause: ProfileError,
}

impl fmt::Display for ProfileWarning {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            out,
            "Loaded {} from {} because {}",
            self.primary.display(),
            self.recovered_from.display(),
            self.cause
        )
    }
}

#[derive(Debug)]
pub enum ProfileError {
    Io {
        path: PathBuf,
        source: io::Error,
    },
    Invalid {
        path: PathBuf,
        source: io::Error,
    },
    NewerVersion {
        path: PathBuf,
        version: u64,
        supported: i32,
    },
    Recovery {
        primary: Box<Self>,
        backup: Box<Self>,
    },
}

impl fmt::Display for ProfileError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(out, "{}: {source}", path.display()),
            Self::Invalid { path, source } => {
                write!(out, "{} is invalid: {source}", path.display())
            }
            Self::NewerVersion {
                path,
                version,
                supported,
            } => write!(
                out,
                "{} uses version {version}, while this build can read through version {supported}.",
                path.display(),
            ),
            Self::Recovery { primary, backup } => write!(out, "{primary}. Backup: {backup}"),
        }
    }
}

impl std::error::Error for ProfileError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } | Self::Invalid { source, .. } => Some(source),
            Self::Recovery { primary, .. } => Some(primary),
            Self::NewerVersion { .. } => None,
        }
    }
}

pub(crate) fn disk_error(path: &Path, source: io::Error) -> ProfileError {
    ProfileError::Io {
        path: path.into(),
        source,
    }
}

pub(crate) fn invalid_document(
    path: &Path,
    cause: impl Into<Box<dyn std::error::Error + Send + Sync>>,
) -> ProfileError {
    ProfileError::Invalid {
        path: path.into(),
        source: io::Error::new(io::ErrorKind::InvalidData, cause),
    }
}

#[derive(Clone, Debug)]
pub struct ProfileStore {
    directory: PathBuf,
    default_workspace: Option<String>,
}

impl ProfileStore {
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
            default_workspace: None,
        }
    }

    pub fn with_default_workspace(mut self, name: &str) -> Self {
        self.default_workspace = Some(name.to_owned());
        self
    }

    pub(crate) fn default_settings(&self) -> Settings {
        Settings::with_default_workspace(self.default_workspace_name())
    }

    pub(crate) fn default_workspace_name(&self) -> &str {
        self.default_workspace
            .as_deref()
            .unwrap_or(DEFAULT_WORKSPACE_NAME)
    }

    pub fn preview_default() -> io::Result<Self> {
        let exe = std::env::current_exe()?;
        let parent = exe
            .parent()
            .ok_or_else(|| io::Error::other("Executable directory is unavailable."))?;
        Ok(Self::new(parent.join("data-rust")))
    }

    pub fn path(&self) -> &Path {
        &self.directory
    }

    pub fn load(&self) -> Result<LoadedProfile, ProfileError> {
        match fs::metadata(&self.directory) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(LoadedProfile {
                    profile: Profile {
                        settings: self.default_settings(),
                        groups: Groups::default(),
                    },
                    warnings: Vec::new(),
                });
            }
            Err(error) => return Err(disk_error(&self.directory, error)),
            Ok(_) => {}
        }
        let lock = self.open_lock()?;
        lock.try_lock_shared()
            .map_err(|error| disk_error(&self.directory, error.into()))?;
        if plain_path(&self.directory.join(SAVE_JOURNAL), false)? {
            drop(lock);
            let _lock = self.lock_writer()?;
            self.finish_pending_save()?;
            return self.load_documents();
        }
        self.load_documents()
    }

    fn load_documents(&self) -> Result<LoadedProfile, ProfileError> {
        let (mut settings, settings_warning) = load_document_or_else(
            &self.directory.join(SETTINGS_FILE),
            SETTINGS_VERSION,
            || self.default_settings(),
        )?;
        let (groups, groups_warning): (Groups, _) =
            load_document(&self.directory.join(GROUPS_FILE), GROUPS_VERSION)?;
        settings.normalize(self.default_workspace_name());
        Ok(LoadedProfile {
            profile: Profile { settings, groups },
            warnings: [settings_warning, groups_warning]
                .into_iter()
                .flatten()
                .collect(),
        })
    }

    /// Stage both documents before replacing either. Resume any interrupted pair on load.
    ///
    /// The lock serializes writers from this implementation. A profile should only
    /// be open in one WindowDock version at a time.
    pub fn save(&self, profile: &Profile) -> Result<(), ProfileError> {
        let _lock = self.lock_writer()?;
        let reset = self.directory.join(crate::reset::REQUEST_FILE);
        if plain_path(&reset, false)? {
            return Err(disk_error(
                &reset,
                io::Error::other("A profile reset is pending."),
            ));
        }
        self.finish_pending_save()?;

        let settings = prepare_document(
            &self.directory.join(SETTINGS_FILE),
            SETTINGS_VERSION,
            &profile.settings,
        )?;
        let groups = prepare_document(
            &self.directory.join(GROUPS_FILE),
            GROUPS_VERSION,
            &profile.groups,
        )?;
        commit_profile_documents(&self.directory, settings, groups)
    }

    /// The caller holds the profile writer lock.
    pub(crate) fn finish_pending_save(&self) -> Result<(), ProfileError> {
        transaction::finish(&self.directory)
    }

    pub(crate) fn lock_writer(&self) -> Result<File, ProfileError> {
        fs::create_dir_all(&self.directory).map_err(|error| disk_error(&self.directory, error))?;
        let file = self.open_lock()?;
        file.try_lock()
            .map_err(|error| disk_error(&self.directory, error.into()))?;
        Ok(file)
    }

    fn open_lock(&self) -> Result<File, ProfileError> {
        let path = self.directory.join(".windowdock-profile.lock");
        plain_path(&path, false)?;
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(|error| disk_error(&path, error))
    }
}

pub(crate) fn commit_profile_documents(
    directory: &Path,
    settings: Option<Replacement>,
    groups: Option<Replacement>,
) -> Result<(), ProfileError> {
    match (settings, groups) {
        (Some(settings), Some(groups)) => transaction::commit(directory, settings, groups),
        (Some(document), None) | (None, Some(document)) => document.commit(),
        (None, None) => Ok(()),
    }
}

fn suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

fn decode<T: DeserializeOwned>(
    path: &Path,
    bytes: &[u8],
    supported: i32,
) -> Result<T, ProfileError> {
    let payload = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let json: Value =
        serde_json::from_slice(payload).map_err(|error| invalid_document(path, error))?;
    let object = json
        .as_object()
        .ok_or_else(|| invalid_document(path, "Expected a JSON object."))?;
    if let Some(version) = object.get("Version").and_then(Value::as_u64)
        && version > supported as u64
    {
        return Err(ProfileError::NewerVersion {
            path: path.into(),
            version,
            supported,
        });
    }
    serde_json::from_value(json).map_err(|error| invalid_document(path, error))
}

pub(crate) fn read_document<T: DeserializeOwned>(
    path: &Path,
    supported: i32,
) -> Result<Option<(T, Vec<u8>)>, ProfileError> {
    read_bounded_document(path, supported, MAX_DOCUMENT_BYTES)
}

pub(crate) fn read_bounded_document<T: DeserializeOwned>(
    path: &Path,
    supported: i32,
    max_bytes: u64,
) -> Result<Option<(T, Vec<u8>)>, ProfileError> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(disk_error(path, error)),
    };
    let metadata = file.metadata().map_err(|error| disk_error(path, error))?;
    if !metadata.is_file() || metadata.len() > max_bytes {
        return Err(invalid_document(
            path,
            "Invalid profile document size or file type.",
        ));
    }
    let mut bytes = Vec::new();
    file.take(max_bytes + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| disk_error(path, error))?;
    if bytes.len() as u64 > max_bytes {
        return Err(invalid_document(
            path,
            "Profile document grew past its size limit.",
        ));
    }
    let document = decode(path, &bytes, supported)?;
    Ok(Some((document, bytes)))
}

pub(crate) fn load_document<T: Default + DeserializeOwned>(
    path: &Path,
    supported: i32,
) -> Result<(T, Option<ProfileWarning>), ProfileError> {
    load_document_or_else(path, supported, T::default)
}

pub(crate) fn load_document_or_else<T: DeserializeOwned>(
    path: &Path,
    supported: i32,
    default: impl FnOnce() -> T,
) -> Result<(T, Option<ProfileWarning>), ProfileError> {
    let failure = match read_document(path, supported) {
        Ok(Some((document, _))) => return Ok((document, None)),
        Ok(None) => None,
        Err(error @ ProfileError::Invalid { .. }) => Some(error),
        Err(error) => return Err(error),
    };
    let backup = suffix(path, ".bak");
    match (failure, read_document::<T>(&backup, supported)) {
        (None, Ok(None)) => Ok((default(), None)),
        (None, Err(error)) | (Some(error), Ok(None)) => Err(error),
        (Some(primary), Err(backup)) => Err(ProfileError::Recovery {
            primary: Box::new(primary),
            backup: Box::new(backup),
        }),
        (cause, Ok(Some((document, _)))) => Ok((
            document,
            Some(ProfileWarning {
                primary: path.into(),
                recovered_from: backup,
                cause: cause.unwrap_or_else(|| {
                    disk_error(
                        path,
                        io::Error::new(io::ErrorKind::NotFound, "Primary file is missing."),
                    )
                }),
            }),
        )),
    }
}

fn prepare_document<T: Default + Serialize + DeserializeOwned>(
    path: &Path,
    supported: i32,
    document: &T,
) -> Result<Option<Replacement>, ProfileError> {
    let bytes = serde_json::to_vec(document).map_err(|error| invalid_document(path, error))?;
    if bytes.len() as u64 > MAX_DOCUMENT_BYTES {
        return Err(invalid_document(
            path,
            "The updated document exceeds 32 MiB.",
        ));
    }
    // Refuse to replace an existing document if the new version is invalid.
    decode::<T>(path, &bytes, supported)?;
    let backup = suffix(path, ".bak");
    let existing = plain_path(path, false)?;
    let previous = read_document::<T>(path, supported);
    let (retention, previous) = match previous {
        Ok(Some((_, previous_bytes))) => {
            if previous_bytes == bytes {
                return Ok(None);
            }
            plain_path(&backup, false)?;
            // An older primary can coexist with a newer version's backup.
            if let Err(error @ (ProfileError::NewerVersion { .. } | ProfileError::Io { .. })) =
                read_document::<T>(&backup, supported)
            {
                return Err(error);
            }
            (Some(backup), Previous::verified(&previous_bytes))
        }
        Ok(None) => {
            let previous = read_document::<T>(&backup, supported)?
                .map_or(Previous::Absent, |(_, bytes)| Previous::verified(&bytes));
            (None, previous)
        }
        Err(ProfileError::Invalid { .. }) => {
            load_document::<T>(path, supported)?;
            let previous = read_document::<T>(&backup, supported)?
                .map_or(Previous::Unknown, |(_, bytes)| Previous::verified(&bytes));
            (
                Some(suffix(path, &format!(".invalid-{}", new_id()))),
                previous,
            )
        }
        Err(error) => return Err(error),
    };

    let mut replacement = stage_bytes(path, &bytes, existing, retention)?;
    replacement.previous = previous;
    Ok(Some(replacement))
}

pub(crate) fn stage_document<T: Serialize>(
    path: &Path,
    document: &T,
    max_bytes: u64,
) -> Result<Replacement, ProfileError> {
    let bytes = serde_json::to_vec(document).map_err(|error| invalid_document(path, error))?;
    if bytes.len() as u64 > max_bytes.min(MAX_DOCUMENT_BYTES) {
        return Err(invalid_document(
            path,
            "The updated document exceeds its size limit.",
        ));
    }
    let existing = plain_path(path, false)?;
    stage_bytes(path, &bytes, existing, None)
}

fn stage_bytes(
    path: &Path,
    bytes: &[u8],
    existing: bool,
    retention: Option<PathBuf>,
) -> Result<Replacement, ProfileError> {
    let temporary_path = suffix(path, &format!(".tmp-{}", new_id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary_path)
        .map_err(|error| disk_error(&temporary_path, error))?;
    let staged = StagedFile(temporary_path, true);
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    written.map_err(|error| disk_error(&staged.0, error))?;
    Ok(Replacement {
        target: path.into(),
        retention,
        staged,
        existing,
        digest: Sha256::digest(bytes).into(),
        previous: Previous::Unknown,
    })
}

pub(crate) fn plain_path(path: &Path, directory: bool) -> Result<bool, ProfileError> {
    match fs::symlink_metadata(path) {
        Ok(metadata)
            if !is_link(&metadata)
                && if directory {
                    metadata.is_dir()
                } else {
                    metadata.is_file()
                } =>
        {
            Ok(true)
        }
        Ok(_) => Err(invalid_document(
            path,
            if directory {
                "Expected a regular directory."
            } else {
                "Expected a regular file."
            },
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(disk_error(path, error)),
    }
}

#[cfg(windows)]
fn is_link(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_link(metadata: &fs::Metadata) -> bool {
    metadata.file_type().is_symlink()
}

struct StagedFile(PathBuf, bool);

impl Drop for StagedFile {
    fn drop(&mut self) {
        if self.1 {
            let _ = fs::remove_file(&self.0);
        }
    }
}

pub(crate) struct Replacement {
    target: PathBuf,
    retention: Option<PathBuf>,
    staged: StagedFile,
    existing: bool,
    digest: [u8; 32],
    previous: Previous,
}

impl Replacement {
    pub(crate) fn commit(self) -> Result<(), ProfileError> {
        if self.existing {
            replace_file(&self.staged.0, &self.target, self.retention.as_deref())
        } else {
            fs::rename(&self.staged.0, &self.target)
        }
        .map_err(|error| disk_error(&self.target, error))
    }
}

#[cfg(windows)]
fn replace_file(source: &Path, target: &Path, retention: Option<&Path>) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null;
    use windows_sys::Win32::Storage::FileSystem::ReplaceFileW;

    let parent = target
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let directory = fs::canonicalize(parent)?;
    let wide = |path: &Path| -> Vec<u16> {
        directory
            .join(path.file_name().expect("profile document filename"))
            .as_os_str()
            .encode_wide()
            .chain([0])
            .collect()
    };
    let target = wide(target);
    let source = wide(source);
    let retention = retention.map(wide);
    // SAFETY: Each argument is a live NUL-terminated UTF-16 path on the same volume.
    // The final arguments are reserved and must be null. Zero flags preserve ACLs.
    let replaced = unsafe {
        ReplaceFileW(
            target.as_ptr(),
            source.as_ptr(),
            retention.as_ref().map_or_else(null, |path| path.as_ptr()),
            0,
            null(),
            null(),
        )
    };
    if replaced == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
fn replace_file(source: &Path, target: &Path, retention: Option<&Path>) -> io::Result<()> {
    // These are regular files on the same volume. Keep the primary readable
    // until the final rename, while retaining the previous inode as the backup.
    if let Some(retention) = retention {
        let temporary_path = suffix(retention, &format!(".tmp-{}", new_id()));
        fs::hard_link(target, &temporary_path)?;
        let temporary_retention = StagedFile(temporary_path, true);
        fs::rename(&temporary_retention.0, retention)?;
    }
    fs::rename(source, target)
}
