use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};

use serde::Serialize;
use uuid::Uuid;

use crate::signal::{bounded, invariant_upper};

pub(crate) fn absolute_path(path: &Path) -> io::Result<PathBuf> {
    if path.as_os_str().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "An agent profile directory is required",
        ));
    }
    let absolute = std::path::absolute(path)?;
    let mut components = PathBuf::new();
    for component in absolute.components() {
        if component == Component::ParentDir {
            components.pop();
        } else {
            components.push(component.as_os_str());
        }
    }
    Ok(components)
}

pub(crate) fn normalize_directory(value: &str, fully_qualified: bool) -> Option<PathBuf> {
    if value.trim().is_empty() || !bounded(value, 2048) {
        return None;
    }
    let expanded = expand_percent_variables(value);
    let path = Path::new(&expanded);
    if fully_qualified && !path.is_absolute() {
        return None;
    }
    absolute_path(path).ok()
}

fn expand_percent_variables(value: &str) -> String {
    let mut remaining = value;
    let mut result = String::new();
    while let Some((before, after)) = remaining.split_once('%') {
        let Some((name, suffix)) = after.split_once('%') else {
            break;
        };
        result.push_str(before);
        if let Ok(expanded) = std::env::var(name) {
            result.push_str(&expanded);
        } else {
            result.push('%');
            result.push_str(name);
            result.push('%');
        }
        remaining = suffix;
    }
    result.push_str(remaining);
    result
}

pub(crate) fn directory_identity(path: &Path) -> String {
    let path = path.to_string_lossy();
    if cfg!(windows) {
        invariant_upper(&path)
    } else {
        path.into_owned()
    }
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

fn invalid_path() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Agent metadata must use an ordinary profile file or directory",
    )
}

pub(crate) fn plain_directory(path: &Path, create: bool) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() && !reparse(&metadata) => Ok(true),
        Ok(_) => Err(invalid_path()),
        Err(error) if error.kind() == io::ErrorKind::NotFound && create => {
            fs::create_dir_all(path)?;
            plain_directory(path, false)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

pub(crate) fn plain_file(path: &Path) -> io::Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() && !reparse(&metadata) => Ok(Some(metadata)),
        Ok(_) => Err(invalid_path()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub(crate) fn read_bounded(path: &Path, limit: u64) -> io::Result<Option<Vec<u8>>> {
    let Some(metadata) = plain_file(path)? else {
        return Ok(None);
    };
    if metadata.len() > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Agent metadata exceeds its size limit",
        ));
    }
    let mut open = OpenOptions::new();
    open.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        open.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = open.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || reparse(&metadata) {
        return Err(invalid_path());
    }
    let mut bytes = Vec::with_capacity(metadata.len().min(limit) as usize);
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Agent metadata exceeds its size limit",
        ));
    }
    Ok(Some(bytes))
}

pub(crate) fn atomic_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let directory = path.parent().ok_or_else(invalid_path)?;
    plain_file(path)?;
    let temp_path = directory.join(format!(".windowdock-agent-{}.tmp", Uuid::new_v4().simple()));
    let mut file = File::options()
        .write(true)
        .create_new(true)
        .open(&temp_path)?;
    let result = (|| {
        serde_json::to_writer(&mut file, value)?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp_path, path)?;
        #[cfg(unix)]
        File::open(directory)?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp_path);
    }
    result
}
