use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const MAX_ARCHIVE_BYTES: u64 = 192 * 1024 * 1024;
pub(crate) const MAX_RELEASE_METADATA: usize = 1024 * 1024;
pub(crate) const MAX_CHECKSUM_BYTES: usize = 4096;
pub(crate) const MAX_NOTES_UNITS: usize = 32_000;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Version([u32; 3]);

impl Version {
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split('.');
        let mut version = [0; 3];
        for component in &mut version {
            let part = parts.next()?;
            if part.is_empty()
                || (part.starts_with('0') && part.len() > 1)
                || !part.bytes().all(|byte| byte.is_ascii_digit())
            {
                return None;
            }
            *component = part.parse::<i32>().ok()? as u32;
        }
        parts.next().is_none().then_some(Self(version))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [major, minor, patch] = self.0;
        write!(out, "{major}.{minor}.{patch}")
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Channel {
    Alpha(u32),
    Beta(u32),
    Rc(u32),
    Stable,
}

pub(crate) fn package_version(text: &str) -> Option<(Version, Channel)> {
    let Some((core, prerelease)) = text.split_once('-') else {
        return Version::parse(text).map(|version| (version, Channel::Stable));
    };
    let (label, sequence) = prerelease.split_once('.')?;
    if sequence.is_empty()
        || (sequence.starts_with('0') && sequence.len() > 1)
        || !sequence.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let sequence = sequence.parse().ok()?;
    let channel = match label {
        "alpha" => Channel::Alpha(sequence),
        "beta" => Channel::Beta(sequence),
        "rc" => Channel::Rc(sequence),
        _ => return None,
    };
    Some((Version::parse(core)?, channel))
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct UpdateNotes {
    pub version: String,
    pub notes: String,
}

impl UpdateNotes {
    pub(crate) fn valid(&self) -> bool {
        package_version(&self.version).is_some()
            && self.notes.encode_utf16().count() <= MAX_NOTES_UNITS
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReleaseOffer {
    pub notes: UpdateNotes,
    pub package_length: u64,
    pub published_digest: Option<String>,
}

impl ReleaseOffer {
    pub fn parse(payload: &[u8], current_version: &str) -> io::Result<Option<Self>> {
        if payload.len() > MAX_RELEASE_METADATA {
            return Err(invalid("Release metadata exceeds its size limit."));
        }
        let release: ReleaseMetadata = serde_json::from_slice(payload)?;
        if release.draft || release.prerelease {
            return Ok(None);
        }
        let Some(offered) = release.tag_name.strip_prefix('v').and_then(Version::parse) else {
            return Ok(None);
        };
        let Some(current) = package_version(current_version) else {
            return Ok(None);
        };
        if (offered, Channel::Stable) <= current {
            return Ok(None);
        }

        let version = offered.to_string();
        let filename = package_name(&version);
        let checksum = format!("{filename}.sha256");
        let mut packages = release.assets.iter().filter(|asset| asset.name == filename);
        let mut checksums = release.assets.iter().filter(|asset| asset.name == checksum);
        let (Some(asset), Some(checksum_asset)) = (packages.next(), checksums.next()) else {
            return Ok(None);
        };
        if packages.next().is_some()
            || checksums.next().is_some()
            || !(1..=MAX_ARCHIVE_BYTES).contains(&asset.size)
            || !(1..=MAX_CHECKSUM_BYTES as u64).contains(&checksum_asset.size)
        {
            return Ok(None);
        }
        let published_digest = asset
            .digest
            .as_deref()
            .map(|digest| {
                digest
                    .strip_prefix("sha256:")
                    .filter(|digest| is_digest(digest))
                    .map(str::to_ascii_lowercase)
                    .ok_or_else(|| invalid("GitHub published an invalid WindowDock archive hash."))
            })
            .transpose()?;
        let notes = bounded_utf16(release.body.as_deref().unwrap_or_default(), MAX_NOTES_UNITS);
        Ok(Some(Self {
            notes: UpdateNotes { version, notes },
            package_length: asset.size,
            published_digest,
        }))
    }

    pub fn package_name(&self) -> String {
        package_name(&self.notes.version)
    }

    pub fn release_url(&self) -> String {
        format!(
            "https://github.com/poikilometis/WindowDock/releases/tag/v{}",
            self.notes.version
        )
    }

    #[cfg(windows)]
    pub(crate) fn asset_url(&self, name: &str) -> String {
        format!(
            "https://github.com/poikilometis/WindowDock/releases/download/v{}/{name}",
            self.notes.version
        )
    }

    pub(crate) fn validate(&self) -> io::Result<()> {
        if !self.notes.valid()
            || Version::parse(&self.notes.version).is_none()
            || !(1..=MAX_ARCHIVE_BYTES).contains(&self.package_length)
            || self
                .published_digest
                .as_deref()
                .is_some_and(|digest| !is_digest(digest))
        {
            return Err(invalid("Invalid WindowDock release offer."));
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct ReleaseMetadata {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    #[serde(default)]
    body: Option<String>,
    assets: Vec<ReleaseAsset>,
}

#[derive(Deserialize)]
struct ReleaseAsset {
    name: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    digest: Option<String>,
}

pub fn parse_checksum(payload: &[u8], package: &str) -> io::Result<String> {
    if payload.len() > MAX_CHECKSUM_BYTES {
        return Err(invalid("The update checksum file is too large."));
    }
    let text = std::str::from_utf8(payload)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let mut fields = text.split_whitespace();
    let digest = fields.next().filter(|digest| is_digest(digest));
    if digest.is_none() || fields.next() != Some(package) || fields.next().is_some() {
        return Err(invalid("Invalid WindowDock release checksum."));
    }
    Ok(digest.expect("validated checksum").to_ascii_lowercase())
}

/// Stream a fixed-size archive into a new file, then check both published hashes.
pub fn write_verified_archive(
    input: impl Read,
    destination: &Path,
    offer: &ReleaseOffer,
    checksum: &str,
) -> io::Result<String> {
    offer.validate()?;
    check_published_digest(offer, checksum)?;
    let output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)?;
    let mut target = NewArchive {
        output,
        path: destination,
        complete: false,
    };
    let (size, actual) = copy_hashed(input, &mut target.output, offer.package_length)?;
    if size != offer.package_length || !actual.eq_ignore_ascii_case(checksum) {
        return Err(invalid(
            "The downloaded archive is incomplete or failed its checksum.",
        ));
    }
    target.output.sync_all()?;
    target.complete = true;
    Ok(actual)
}

struct NewArchive<'a> {
    output: File,
    path: &'a Path,
    complete: bool,
}

impl Drop for NewArchive<'_> {
    fn drop(&mut self) {
        if !self.complete {
            let _ = std::fs::remove_file(self.path);
        }
    }
}

pub(crate) fn check_published_digest(offer: &ReleaseOffer, checksum: &str) -> io::Result<()> {
    if !is_digest(checksum)
        || offer
            .published_digest
            .as_ref()
            .is_some_and(|published| !published.eq_ignore_ascii_case(checksum))
    {
        return Err(invalid(
            "The archive checksum disagrees with the GitHub asset digest.",
        ));
    }
    Ok(())
}

pub fn verify_archive(input: impl Read, expected: &str) -> io::Result<u64> {
    if !is_digest(expected) {
        return Err(invalid("Invalid archive checksum."));
    }
    let (size, digest) = copy_hashed(input, io::sink(), MAX_ARCHIVE_BYTES)?;
    if size == 0 || !digest.eq_ignore_ascii_case(expected) {
        return Err(invalid("The update archive failed its checksum."));
    }
    Ok(size)
}

pub(crate) fn copy_hashed(
    mut input: impl Read,
    mut output: impl Write,
    limit: u64,
) -> io::Result<(u64, String)> {
    let mut sha = Sha256::new();
    let mut block = [0; 32 * 1024];
    let mut total = 0;
    loop {
        let count = input.read(&mut block)?;
        if count == 0 {
            break;
        }
        total += count as u64;
        if total > limit {
            return Err(invalid("The archive exceeds its size limit."));
        }
        let block = &block[..count];
        sha.update(block);
        output.write_all(block)?;
    }
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut digest = String::with_capacity(64);
    for byte in sha.finalize() {
        digest.push(char::from(HEX[usize::from(byte >> 4)]));
        digest.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    Ok((total, digest))
}

pub(crate) fn package_name(version: &str) -> String {
    format!("WindowDock-{version}-rust-win-x64.zip")
}

pub(crate) fn is_digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(crate) fn bounded_utf16(text: &str, limit: usize) -> String {
    let mut units = 0;
    text.chars()
        .take_while(|character| {
            units += character.len_utf16();
            units <= limit
        })
        .collect()
}

pub(crate) fn invalid(message: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
