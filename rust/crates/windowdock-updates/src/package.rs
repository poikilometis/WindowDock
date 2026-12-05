use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

use crate::archive::{
    EXE_NAME, FileInventory, INTEGRATION_NAME, INVENTORY_NAME, MAX_ENTRIES, MAX_EXTRACT_BYTES,
    archive_path, digest_file, open_plain, plain_path, read_file_bounded, verify_hook_manifest,
};
use crate::release::{MAX_ARCHIVE_BYTES, copy_hashed, invalid, package_name, parse_checksum};
use crate::{product_version, stage_verified};

/// Assemble a portable archive from an explicit release staging directory.
pub fn package_windows(stage: &Path, output: &Path) -> io::Result<PathBuf> {
    if !cfg!(target_feature = "crt-static") {
        return Err(invalid(
            "Build the portable package with the static Windows C runtime.",
        ));
    }
    plain_path(stage, true)?;
    plain_path(output, true)?;
    let version = env!("CARGO_PKG_VERSION");
    if product_version(&stage.join(EXE_NAME))? != version {
        return Err(invalid(
            "The staged executable has the wrong product version.",
        ));
    }
    verify_hook_manifest(&stage.join(INTEGRATION_NAME))?;
    for required in [
        "LICENSE",
        "THIRD-PARTY-NOTICES.txt",
        "Uninstall-WindowDock.ps1",
    ] {
        open_plain(&stage.join(required))?;
    }
    let stage = stage.canonicalize()?;
    let output = output.canonicalize()?;
    if output.starts_with(&stage) {
        return Err(invalid(
            "Write the ZIP outside the package staging directory.",
        ));
    }

    let mut files = BTreeMap::new();
    let mut total_size = 0;
    collect_files(&stage, &stage, &mut files, &mut total_size)?;
    let inventory = FileInventory {
        product: "WindowDock".into(),
        format: 1,
        files: files.keys().cloned().collect(),
        executable_sha256: files[EXE_NAME].clone(),
        runtime: Some("rust".into()),
        file_sha256: files,
    };
    inventory.paths()?;
    let manifest = serde_json::to_vec_pretty(&inventory)?;
    if manifest.len() > 2 * 1024 * 1024 || total_size + manifest.len() as u64 > MAX_EXTRACT_BYTES {
        return Err(invalid("The package inventory exceeds its size limit."));
    }

    let name = package_name(version);
    let checksum = output.join(format!("{name}.sha256"));
    let archive = output.join(&name);
    if checksum.exists() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            checksum.display().to_string(),
        ));
    }
    let mut file = NewFile::create(archive.clone())?;
    {
        let mut zip = ZipWriter::new(&mut file.file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        let mut budget = MAX_EXTRACT_BYTES - manifest.len() as u64;
        for path in &inventory.files {
            let input = open_plain(&stage.join(path))?;
            zip.start_file(path, options).map_err(invalid)?;
            let (size, digest) = copy_hashed(input, &mut zip, budget)?;
            budget -= size;
            if digest != inventory.file_sha256[path] {
                return Err(invalid(
                    "A file changed while the portable package was being built.",
                ));
            }
        }
        zip.start_file(INVENTORY_NAME, options).map_err(invalid)?;
        zip.write_all(&manifest)?;
        zip.finish().map_err(invalid)?;
    }
    file.file.sync_all()?;
    file.commit();
    let result = (|| {
        if fs::metadata(&archive)?.len() > MAX_ARCHIVE_BYTES {
            return Err(invalid("The portable ZIP exceeds its size limit."));
        }
        let digest = digest_file(&archive)?;
        let mut hash_file = NewFile::create(checksum)?;
        writeln!(hash_file.file, "{digest}  {name}")?;
        hash_file.file.sync_all()?;
        hash_file.commit();
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&archive);
    }
    result.map(|()| archive)
}

fn collect_files(
    root: &Path,
    directory: &Path,
    files: &mut BTreeMap<String, String>,
    total_size: &mut u64,
) -> io::Result<()> {
    for entry in directory.read_dir()? {
        let path = entry?.path();
        let relative = path.strip_prefix(root).map_err(invalid)?;
        let name = relative
            .to_str()
            .ok_or_else(|| invalid("A staged package path is not Unicode."))?
            .replace('\\', "/");
        archive_path(&name, false)?;
        if name.eq_ignore_ascii_case(INVENTORY_NAME) {
            return Err(invalid("Use a fresh package staging directory."));
        }
        if fs::symlink_metadata(&path)?.is_dir() {
            plain_path(&path, true)?;
            collect_files(root, &path, files, total_size)?;
        } else {
            let file = open_plain(&path)?;
            *total_size = total_size.saturating_add(file.metadata()?.len());
            if *total_size > MAX_EXTRACT_BYTES || files.len() == MAX_ENTRIES - 1 {
                return Err(invalid(
                    "The package staging directory exceeds its size limits.",
                ));
            }
            drop(file);
            files.insert(name, digest_file(&path)?);
        }
    }
    Ok(())
}

/// Extract and validate a Windows archive using the same verifier as the app updater.
pub fn verify_windows_package(archive: &Path, destination: &Path) -> io::Result<()> {
    let version = env!("CARGO_PKG_VERSION");
    let name = package_name(version);
    let checksum = archive.with_file_name(format!("{name}.sha256"));
    let checksum = parse_checksum(&read_file_bounded(&checksum, 4096)?, &name)?;
    stage_verified(archive, destination, &checksum)?.verify_rust_build(version)
}

struct NewFile {
    path: PathBuf,
    file: File,
    committed: bool,
}

impl NewFile {
    fn create(path: PathBuf) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)?;
        Ok(Self {
            path,
            file,
            committed: false,
        })
    }

    fn commit(mut self) {
        self.committed = true;
    }
}

impl Drop for NewFile {
    fn drop(&mut self) {
        if !self.committed {
            let _ = fs::remove_file(&self.path);
        }
    }
}
