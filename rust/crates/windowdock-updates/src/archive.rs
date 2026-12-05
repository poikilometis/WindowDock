use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde::Deserialize;
use zip::{CompressionMethod, ZipArchive};

use crate::release::{invalid, is_digest, verify_archive};

pub(crate) const MAX_EXTRACT_BYTES: u64 = 420 * 1024 * 1024;
const MAX_ENTRIES: usize = 4096;
const END_RECORD: [u8; 4] = *b"PK\x05\x06";
const ENTRY_RECORD: [u8; 4] = *b"PK\x01\x02";
const ENTRY_HEADER_BYTES: usize = 46;
const END_HEADER_BYTES: usize = 22;

#[derive(Debug)]
pub struct StagedPackage {
    pub(crate) directory: PathBuf,
    pub(crate) files: Vec<PathBuf>,
}

impl StagedPackage {
    pub fn path(&self) -> &Path {
        &self.directory
    }

    pub fn files(&self) -> &[PathBuf] {
        &self.files
    }

    #[cfg(windows)]
    pub fn verify_windows_build(&self, requested_version: &str) -> io::Result<()> {
        self.verify_inventory()?;
        if crate::product_version(&self.directory.join("WindowDock.exe"))? != requested_version {
            return Err(invalid(
                "The archive does not contain the requested WindowDock build.",
            ));
        }
        Ok(())
    }

    pub(crate) fn verify_inventory(&self) -> io::Result<()> {
        let exe = self.directory.join("WindowDock.exe");
        let integration = self.directory.join("WindowDock.integration.json");
        if !plain_path(&exe, false)? || !plain_path(&integration, false)? {
            return Err(invalid(
                "The archive is missing the WindowDock executable or hook manifest.",
            ));
        }
        let integration: HookManifest =
            serde_json::from_slice(&read_file_bounded(&integration, 32 * 1024)?)?;
        if integration.product != "WindowDock" || integration.hook_protocol != 1 {
            return Err(invalid(
                "The update uses an unsupported WindowDock hook manifest.",
            ));
        }
        let manifest = self.directory.join("WindowDock.uninstall.json");
        if !plain_path(&manifest, false)? {
            return Err(invalid(
                "The update is missing the portable package inventory.",
            ));
        }
        let inventory: FileInventory =
            serde_json::from_slice(&read_file_bounded(&manifest, 2 * 1024 * 1024)?)?;
        let listed = inventory
            .files
            .iter()
            .try_fold(HashSet::new(), |mut listed, name| {
                let parsed = archive_path(name, false)?;
                if !listed.insert(normalized(&parsed)) {
                    return Err(invalid("The portable inventory contains duplicate names."));
                }
                Ok(listed)
            })?;
        let staged = self
            .files
            .iter()
            .filter(|path| *path != Path::new("WindowDock.uninstall.json"))
            .map(|path| normalized(path))
            .collect::<HashSet<_>>();
        if inventory.product != "WindowDock"
            || inventory.format != 1
            || listed != staged
            || !is_digest(&inventory.executable_sha256)
        {
            return Err(invalid(
                "The files in the portable update differ from its published inventory.",
            ));
        }
        verify_archive(open_plain(&exe)?, &inventory.executable_sha256)?;
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HookManifest {
    product: String,
    hook_protocol: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileInventory {
    product: String,
    format: u32,
    files: Vec<String>,
    executable_sha256: String,
}

pub fn stage_verified(
    archive: &Path,
    destination: &Path,
    checksum: &str,
) -> io::Result<StagedPackage> {
    let mut file = open_plain(archive)?;
    let length = verify_archive(&mut file, checksum)?;
    let (entry_count, central_start) = inspect_directory(&mut file, length)?;
    let mut zip = ZipArchive::new(file).map_err(invalid)?;
    if zip.len() != entry_count || zip.central_directory_start() != central_start {
        return Err(invalid(
            "The archive has duplicate entries or inconsistent directory metadata.",
        ));
    }
    let mut entries = BTreeMap::new();
    let mut files = Vec::new();
    let mut unpacked = 0;
    for index in 0..zip.len() {
        let entry = zip.by_index_raw(index).map_err(invalid)?;
        let name = entry.name().replace('\\', "/");
        let folder = name.ends_with('/');
        let path = archive_path(&name, folder)?;
        let end = entry.data_start().checked_add(entry.compressed_size());
        if entry.is_symlink()
            || entry.encrypted()
            || !matches!(
                entry.compression(),
                CompressionMethod::Stored | CompressionMethod::Deflated
            )
            || end.is_none_or(|end| end > central_start)
            || (folder && entry.size() != 0)
        {
            return Err(invalid(
                "The update archive contains an unsupported file entry.",
            ));
        }
        register(&mut entries, &path, folder)?;
        if !folder {
            let size = entry.size();
            if size > MAX_EXTRACT_BYTES - unpacked {
                return Err(invalid("The extracted update exceeds its size limit."));
            }
            unpacked += size;
            files.push((index, path, size));
        }
    }

    if plain_path(destination, true)? {
        if destination.read_dir()?.next().is_some() {
            return Err(invalid("The update requires an empty staging directory."));
        }
    } else {
        fs::create_dir(destination)?;
    }
    for (index, relative, size) in &files {
        let path = destination.join(relative);
        let parent = path.parent().expect("staged file has a parent");
        create_plain_directories(destination, parent)?;
        let file = zip.by_index(*index).map_err(invalid)?;
        let mut output = OpenOptions::new().write(true).create_new(true).open(path)?;
        let copied = io::copy(&mut file.take(*size + 1), &mut output)?;
        if copied != *size {
            return Err(invalid("An update file does not match its declared size."));
        }
        output.sync_all()?;
    }
    Ok(StagedPackage {
        directory: destination.into(),
        files: files.into_iter().map(|(_, file, _)| file).collect(),
    })
}

/// Read the fixed-size ZIP directory fields first, before an archive reader allocates.
/// The portable package limits fit the classic ZIP format.
fn inspect_directory(file: &mut File, length: u64) -> io::Result<(usize, u64)> {
    let tail_bytes = length.min((END_HEADER_BYTES + u16::MAX as usize) as u64);
    let mut tail = vec![0; tail_bytes as usize];
    file.seek(SeekFrom::Start(length - tail_bytes))?;
    file.read_exact(&mut tail)?;
    let (ox, header) = tail
        .windows(END_HEADER_BYTES)
        .enumerate()
        .rev()
        .find(|(index, window)| {
            window.starts_with(&END_RECORD)
                && *index + END_HEADER_BYTES + usize::from(u16_at(window, 20)) == tail.len()
        })
        .ok_or_else(|| invalid("The ZIP end directory is invalid."))?;
    let end = length - tail_bytes + ox as u64;
    let count = usize::from(u16_at(header, 10));
    let start = u64::from(u32_at(header, 16));
    let size = u64::from(u32_at(header, 12));
    if count == 0
        || count > MAX_ENTRIES
        || usize::from(u16_at(header, 8)) != count
        || u16_at(header, 4) != 0
        || u16_at(header, 6) != 0
        || start + size != end
    {
        return Err(invalid(
            "The ZIP directory exceeds its limits or uses an unsupported format.",
        ));
    }
    file.seek(SeekFrom::Start(start))?;
    for _ in 0..count {
        let mut header = [0; ENTRY_HEADER_BYTES];
        file.read_exact(&mut header)?;
        let attributes = u32_at(&header, 38);
        if !header.starts_with(&ENTRY_RECORD)
            || u16_at(&header, 34) != 0
            || attributes & 0x0400 != 0
            || (attributes >> 16) & 0xf000 == 0xa000
            || usize::from(u16_at(&header, 28)) > 2048
        {
            return Err(invalid(
                "The archive contains a linked or invalid directory entry.",
            ));
        }
        let variable = u64::from(u16_at(&header, 28))
            + u64::from(u16_at(&header, 30))
            + u64::from(u16_at(&header, 32));
        let next = file.stream_position()? + variable;
        if next > end {
            return Err(invalid(
                "A ZIP directory entry exceeds its declared bounds.",
            ));
        }
        file.seek(SeekFrom::Start(next))?;
    }
    if file.stream_position()? != end {
        return Err(invalid(
            "The ZIP directory contains an invalid entry count.",
        ));
    }
    file.rewind()?;
    Ok((count, start))
}

fn u16_at(data: &[u8], index: usize) -> u16 {
    u16::from_le_bytes(
        data[index..index + 2]
            .try_into()
            .expect("bounded ZIP header"),
    )
}

fn u32_at(data: &[u8], index: usize) -> u32 {
    u32::from_le_bytes(
        data[index..index + 4]
            .try_into()
            .expect("bounded ZIP header"),
    )
}

fn register(
    entries: &mut BTreeMap<String, (PathBuf, bool, bool)>,
    path: &Path,
    folder: bool,
) -> io::Result<()> {
    let mut partial = PathBuf::new();
    let mut components = path.components().peekable();
    while let Some(component) = components.next() {
        partial.push(component);
        let explicit = components.peek().is_none();
        let directory = !explicit || folder;
        let record = entries
            .entry(normalized(&partial))
            .or_insert_with(|| (partial.clone(), directory, false));
        if record.0 != partial || record.1 != directory || (explicit && record.2) {
            return Err(invalid("The update archive contains conflicting paths."));
        }
        record.2 |= explicit;
    }
    Ok(())
}

pub(crate) fn archive_path(name: &str, folder: bool) -> io::Result<PathBuf> {
    if name.encode_utf16().count() > 512 {
        return Err(invalid("An update archive path is too long."));
    }
    let name = if folder {
        name.strip_suffix('/').unwrap_or(name)
    } else {
        name
    };
    let mut path = PathBuf::new();
    for (index, segment) in name.split('/').enumerate() {
        if index >= 32 || !valid_windows_name(segment) || (index == 0 && reserved(segment)) {
            return Err(invalid("The update archive contains an invalid path."));
        }
        path.push(segment);
    }
    Ok(path)
}

fn reserved(name: &str) -> bool {
    name.eq_ignore_ascii_case("data")
        || name.eq_ignore_ascii_case(".git")
        || name.eq_ignore_ascii_case(".windowdock-update.lock")
        || name.to_ascii_lowercase().starts_with(".windowdock-update-")
}

pub fn valid_windows_name(name: &str) -> bool {
    let units = name.encode_utf16().count();
    if units == 0
        || units > 255
        || name.ends_with(['.', ' '])
        || name.chars().any(|c| c < ' ' || "<>:\"/\\|?*".contains(c))
    {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or(name)
        .trim_end_matches(' ')
        .to_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return false;
    }
    !stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|suffix| suffix.chars().count() == 1 && "123456789¹²³".contains(suffix))
}

pub(crate) fn normalized(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/").to_uppercase()
}

pub(crate) fn read_file_bounded(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let file = open_plain(path)?;
    if file.metadata()?.len() > limit {
        return Err(invalid("The update metadata exceeds its size limit."));
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(invalid("The update metadata exceeds its size limit."));
    }
    Ok(bytes)
}

pub(crate) fn open_plain(path: &Path) -> io::Result<File> {
    if !plain_path(path, false)? {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "An update file is missing.",
        ));
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
        };
        options
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || is_link(&metadata) {
        return Err(invalid(
            "The portable update path contains a link or unexpected file type.",
        ));
    }
    Ok(file)
}

pub(crate) fn plain_path(path: &Path, directory: bool) -> io::Result<bool> {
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
        Ok(_) => Err(invalid(
            "The portable update path contains a link or unexpected file type.",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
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

pub(crate) fn create_plain_directories(root: &Path, directory: &Path) -> io::Result<()> {
    let mut path = root.to_owned();
    for part in directory.strip_prefix(root).map_err(invalid)?.components() {
        path.push(part);
        if !plain_path(&path, true)? {
            fs::create_dir(&path)?;
        }
    }
    Ok(())
}
