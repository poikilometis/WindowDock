use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};

use uuid::Uuid;

use crate::HookError;

pub(crate) const MAX_SETTINGS_BYTES: u64 = 8 * 1024 * 1024;
pub(crate) const MAX_JOURNAL_BYTES: u64 = 64 * 1024;

pub(crate) fn absolute(path: &Path) -> Result<PathBuf, HookError> {
    std::path::absolute(path)
        .map_err(|error| HookError::io(path, "Could not resolve the integration path", error))
}

pub(crate) fn same_path(first: &Path, second: &Path) -> bool {
    if !cfg!(windows) {
        first == second
    } else {
        fn components(path: &Path) -> String {
            path.to_string_lossy()
                .chars()
                .map(|ch| {
                    if ch == '/' {
                        return '\\';
                    }
                    let mut uppercase = ch.to_uppercase();
                    match (uppercase.next(), uppercase.next()) {
                        (Some(single), None) => single,
                        _ => ch,
                    }
                })
                .collect()
        }
        components(first) == components(second)
    }
}

pub(crate) fn project_file(root: &Path, relative: &Path) -> Result<PathBuf, HookError> {
    let mut parts = relative.components().peekable();
    if parts.peek().is_none() {
        return Err(HookError::new(
            Some(root),
            "A project settings file is required",
        ));
    }
    let mut full = root.to_owned();
    while let Some(part) = parts.next() {
        let Component::Normal(name) = part else {
            return Err(HookError::new(
                Some(relative),
                "The settings path is outside the project",
            ));
        };
        full.push(name);
        match fs::symlink_metadata(&full) {
            Ok(metadata) if reparse(&metadata) => {
                return Err(HookError::new(
                    Some(&full),
                    "The settings path contains a symbolic link or junction",
                ));
            }
            Ok(metadata) if parts.peek().is_some() && !metadata.is_dir() => {
                return Err(HookError::new(
                    Some(&full),
                    "A settings directory is occupied by a file",
                ));
            }
            Ok(metadata) if parts.peek().is_none() && !metadata.is_file() => {
                return Err(HookError::new(
                    Some(&full),
                    "A settings file is occupied by a directory",
                ));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(HookError::io(
                    &full,
                    "Could not inspect the settings path",
                    error,
                ));
            }
        }
    }
    Ok(full)
}

fn reparse(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    metadata.file_type().is_symlink()
}

pub(crate) struct Snapshot {
    pub relative: PathBuf,
    pub path: PathBuf,
    pub bytes: Option<Vec<u8>>,
    limit: u64,
}

impl Snapshot {
    pub fn load(root: &Path, relative: &Path, limit: u64) -> Result<Self, HookError> {
        let path = project_file(root, relative)?;
        let bytes = bounded_read(&path, limit)?;
        Ok(Self {
            relative: relative.to_owned(),
            path,
            bytes,
            limit,
        })
    }

    pub fn still_matches(&self, root: &Path, expected: Option<&[u8]>) -> Result<bool, HookError> {
        let path = project_file(root, &self.relative)?;
        Ok(bounded_read(&path, self.limit)?.as_deref() == expected)
    }

    pub fn replace(
        &self,
        root: &Path,
        expected: Option<&[u8]>,
        target: Option<&[u8]>,
    ) -> Result<(), HookError> {
        if !self.still_matches(root, expected)? {
            return Err(HookError::new(
                Some(&self.path),
                "The settings changed during preparation",
            ));
        }
        match target {
            Some(bytes) => {
                if bytes.len() as u64 > self.limit {
                    return Err(HookError::new(
                        Some(&self.path),
                        "The generated settings exceed the file size limit",
                    ));
                }
                let path = project_file(root, &self.relative)?;
                atomic_write(&path, expected.is_some(), bytes)
                    .map_err(|error| HookError::io(&path, "Could not write the settings", error))
            }
            None if expected.is_some() => {
                let path = project_file(root, &self.relative)?;
                fs::remove_file(&path)
                    .map_err(|error| HookError::io(&path, "Could not remove the settings", error))
            }
            None => Ok(()),
        }
    }
}

fn bounded_read(path: &Path, limit: u64) -> Result<Option<Vec<u8>>, HookError> {
    let mut options = OpenOptions::new();
    options.read(true);
    no_follow(&mut options);
    let file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(HookError::io(path, "Could not read the settings", error)),
    };
    let metadata = file
        .metadata()
        .map_err(|error| HookError::io(path, "Could not inspect the settings", error))?;
    if !metadata.is_file() || reparse(&metadata) {
        return Err(HookError::new(
            Some(path),
            "The settings path is no longer an ordinary file",
        ));
    }
    if metadata.len() > limit {
        return Err(HookError::new(Some(path), "The settings file is too large"));
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| HookError::io(path, "Could not read the settings", error))?;
    if bytes.len() as u64 > limit {
        return Err(HookError::new(Some(path), "The settings file is too large"));
    }
    Ok(Some(bytes))
}

pub(crate) struct ProjectLock {
    _file: File,
}

#[cfg(not(windows))]
impl Drop for ProjectLock {
    fn drop(&mut self) {
        // A child launching elsewhere in the process can briefly hold an inherited
        // descriptor until exec. Release the shared flock at the end of the operation.
        let _ = self._file.unlock();
    }
}

pub(crate) fn acquire_lock(root: &Path) -> Result<ProjectLock, HookError> {
    let relative = Path::new(".windowdock/integrations/setup.lock");
    let path = project_file(root, relative)?;
    create_parent(&path).map_err(|error| {
        HookError::io(
            &path,
            "Could not create the integration state directory",
            error,
        )
    })?;
    let path = project_file(root, relative)?;
    let mut options = File::options();
    options.read(true).write(true).create(true).truncate(false);
    no_follow(&mut options);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        // The released .NET app uses FileShare.None for the same lock.
        options.share_mode(0);
    }
    let file = options.open(&path).map_err(|error| {
        HookError::io(
            &path,
            "Could not acquire the project integration lock",
            error,
        )
    })?;
    let metadata = file.metadata().map_err(|error| {
        HookError::io(
            &path,
            "Could not inspect the project integration lock",
            error,
        )
    })?;
    if !metadata.is_file() || reparse(&metadata) {
        return Err(HookError::new(
            Some(&path),
            "The project integration lock is not an ordinary file",
        ));
    }
    #[cfg(not(windows))]
    file.try_lock().map_err(|error| {
        HookError::io(
            &path,
            "Could not acquire the project integration lock",
            error.into(),
        )
    })?;
    Ok(ProjectLock { _file: file })
}

#[cfg(windows)]
fn no_follow(options: &mut OpenOptions) {
    use std::os::windows::fs::OpenOptionsExt as _;
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
    options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
}

#[cfg(not(windows))]
fn no_follow(_: &mut OpenOptions) {}

fn create_parent(path: &Path) -> io::Result<&Path> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    fs::create_dir_all(parent)?;
    Ok(parent)
}

fn atomic_write(path: &Path, existing: bool, bytes: &[u8]) -> io::Result<()> {
    #[cfg(unix)]
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};

    let directory = create_parent(path)?;
    let id = Uuid::new_v4().simple().to_string();
    let temporary = directory.join(format!(".windowdock-{id}.tmp"));
    let mut options = File::options();
    options.create_new(true).write(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(&temporary)?;
    let result = (|| {
        file.write_all(bytes)?;
        #[cfg(unix)]
        if existing {
            let metadata = fs::symlink_metadata(path)?;
            if !metadata.is_file() || reparse(&metadata) {
                return Err(io::Error::other(
                    "The settings path is no longer an ordinary file",
                ));
            }
            let mode = metadata.permissions().mode() & 0o777;
            file.set_permissions(fs::Permissions::from_mode(mode))?;
        }
        file.sync_all()?;
        drop(file);
        replace_file(path, &temporary, existing)?;
        #[cfg(unix)]
        if let Err(error) = File::open(directory)?.sync_all()
            && !matches!(
                error.kind(),
                io::ErrorKind::InvalidInput | io::ErrorKind::Unsupported
            )
        {
            return Err(error);
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

#[cfg(windows)]
fn replace_file(path: &Path, temporary: &Path, existing: bool) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt as _;
    use std::ptr;
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_WRITE_THROUGH, MoveFileExW, ReplaceFileW,
    };

    let wide = |path: &Path| {
        let body: Vec<_> = path.as_os_str().encode_wide().collect();
        let slash = u16::from(b'\\');
        let prefix: Vec<_> = r"\\?\".encode_utf16().collect();
        if body.len() < 260 || body.starts_with(&prefix) {
            body.into_iter().chain([0]).collect::<Vec<_>>()
        } else if body.starts_with(&[slash, slash]) {
            r"\\?\UNC\"
                .encode_utf16()
                .chain(body.into_iter().skip(2))
                .chain([0])
                .collect()
        } else {
            prefix.into_iter().chain(body).chain([0]).collect()
        }
    };
    let target = wide(path);
    let source = wide(temporary);
    if !existing {
        // SAFETY: both paths are NUL-terminated and the rename disallows replacement of a newly created file.
        return if unsafe { MoveFileExW(source.as_ptr(), target.as_ptr(), MOVEFILE_WRITE_THROUGH) }
            != 0
        {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        };
    }
    let recovery = temporary.with_extension("rollback");
    let backup = wide(&recovery);
    // SAFETY: the three paths are NUL-terminated names on the same volume. The backup
    // preserves the original even if Windows reports an incomplete replacement.
    if unsafe {
        ReplaceFileW(
            target.as_ptr(),
            source.as_ptr(),
            backup.as_ptr(),
            0,
            ptr::null(),
            ptr::null(),
        )
    } != 0
    {
        let _ = fs::remove_file(recovery);
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if recovery.is_file() && !path.exists() {
        // SAFETY: the rollback rename stays in this directory and cannot overwrite a concurrent file.
        unsafe { MoveFileExW(backup.as_ptr(), target.as_ptr(), MOVEFILE_WRITE_THROUGH) };
    }
    Err(error)
}

#[cfg(not(windows))]
fn replace_file(path: &Path, temporary: &Path, existing: bool) -> io::Result<()> {
    if existing {
        let permissions = fs::metadata(path)?.permissions();
        fs::set_permissions(temporary, permissions)?;
        fs::rename(temporary, path)
    } else {
        fs::hard_link(temporary, path)?;
        fs::remove_file(temporary)
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Encoding {
    Utf8(bool),
    Utf16Le,
    Utf16Be,
    Utf32Le,
    Utf32Be,
}

impl Encoding {
    pub fn read(bytes: &[u8]) -> Result<(Self, String), &'static str> {
        for (prefix, encoding) in [
            (b"\xff\xfe\0\0".as_slice(), Self::Utf32Le),
            (b"\0\0\xfe\xff", Self::Utf32Be),
            (b"\xff\xfe", Self::Utf16Le),
            (b"\xfe\xff", Self::Utf16Be),
            (b"\xef\xbb\xbf", Self::Utf8(true)),
        ] {
            if let Some(content) = bytes.strip_prefix(prefix) {
                return encoding.decode(content).map(|text| (encoding, text));
            }
        }
        Self::Utf8(false)
            .decode(bytes)
            .map(|text| (Self::Utf8(false), text))
    }

    fn decode(self, bytes: &[u8]) -> Result<String, &'static str> {
        const ERROR: &str = "The settings contain an invalid Unicode encoding";
        match self {
            Self::Utf8(_) => String::from_utf8(bytes.to_vec()).map_err(|_| ERROR),
            Self::Utf16Le | Self::Utf16Be => {
                let (units, extra) = bytes.as_chunks::<2>();
                if !extra.is_empty() {
                    return Err(ERROR);
                }
                let units: Vec<_> = units
                    .iter()
                    .map(|&unit| {
                        if matches!(self, Self::Utf16Le) {
                            u16::from_le_bytes(unit)
                        } else {
                            u16::from_be_bytes(unit)
                        }
                    })
                    .collect();
                String::from_utf16(&units).map_err(|_| ERROR)
            }
            Self::Utf32Le | Self::Utf32Be => {
                let (units, extra) = bytes.as_chunks::<4>();
                if !extra.is_empty() {
                    return Err(ERROR);
                }
                units
                    .iter()
                    .map(|&unit| {
                        let code = if matches!(self, Self::Utf32Le) {
                            u32::from_le_bytes(unit)
                        } else {
                            u32::from_be_bytes(unit)
                        };
                        char::from_u32(code).ok_or(ERROR)
                    })
                    .collect()
            }
        }
    }

    pub fn encode(self, text: &str) -> Vec<u8> {
        match self {
            Self::Utf8(false) => text.as_bytes().to_vec(),
            Self::Utf8(true) => [b"\xef\xbb\xbf".as_slice(), text.as_bytes()].concat(),
            Self::Utf16Le => [0xff, 0xfe]
                .into_iter()
                .chain(text.encode_utf16().flat_map(u16::to_le_bytes))
                .collect(),
            Self::Utf16Be => [0xfe, 0xff]
                .into_iter()
                .chain(text.encode_utf16().flat_map(u16::to_be_bytes))
                .collect(),
            Self::Utf32Le => [0xff, 0xfe, 0, 0]
                .into_iter()
                .chain(text.chars().flat_map(|ch| (ch as u32).to_le_bytes()))
                .collect(),
            Self::Utf32Be => [0, 0, 0xfe, 0xff]
                .into_iter()
                .chain(text.chars().flat_map(|ch| (ch as u32).to_be_bytes()))
                .collect(),
        }
    }
}
