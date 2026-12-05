use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io;
use std::path::{Component, Path, PathBuf};

use uuid::Uuid;

use crate::archive::{
    EXE_NAME, FileInventory, INTEGRATION_NAME, INVENTORY_NAME, digest_file, normalized, plain_path,
    valid_windows_name, verify_hook_manifest,
};
use crate::deployment::copy_durable;
use crate::release::invalid;
use crate::win32::{close_installed_processes, move_new, pin_directory, product_version};
use crate::worker::install_lock;

/// The unpacked Rust distribution uses the same default profile as the .NET package.
/// A Cargo build without a package inventory still uses an isolated development profile.
pub fn is_portable(executable: &Path) -> bool {
    executable
        .parent()
        .and_then(|root| FileInventory::read(root).ok())
        .is_some_and(|inventory| {
            inventory.runtime.as_deref() == Some("rust") && inventory.paths().is_ok()
        })
}

pub fn portable_cli(args: &[impl AsRef<OsStr>]) -> Option<io::Result<u8>> {
    let (option, tail) = args.split_first()?;
    let option = option.as_ref();
    if option == "--uninstall-portable" {
        return Some((|| {
            let (executable, remove_data) = match tail {
                [executable] => (executable, false),
                [executable, remove] if remove.as_ref() == "--remove-data" => (executable, true),
                _ => {
                    return Err(invalid(
                        "Usage: --uninstall-portable YOUR-INSTALLED-EXE [--remove-data]",
                    ));
                }
            };
            uninstall(Path::new(executable.as_ref()), remove_data)?;
            Ok(0)
        })());
    }
    if option == "--migrate-portable" {
        return Some((|| {
            let [old_executable] = tail else {
                return Err(invalid(
                    "Usage: --migrate-portable YOUR-LEGACY-INSTALLED-EXE",
                ));
            };
            let backup = migrate(Path::new(old_executable.as_ref()))?;
            println!(
                "WindowDock was migrated in place. The previous program is saved at {}",
                backup.display()
            );
            Ok(0)
        })());
    }
    None
}

fn uninstall(executable: &Path, remove_data: bool) -> io::Result<()> {
    let (root, exe_name, _pins) = pin_installation(executable)?;
    let _lock = install_lock(&root)?;
    let inventory = FileInventory::read(&root)?;
    if inventory.runtime.as_deref() != Some("rust") {
        return Err(invalid(
            "Use the uninstaller that came with this WindowDock package.",
        ));
    }
    let worker = std::env::current_exe()?.canonicalize()?;
    if normalized(&worker) == normalized(&root.join(&exe_name)) {
        return Err(invalid(
            "Run Uninstall-WindowDock.ps1 so WindowDock can remove its executable.",
        ));
    }
    if !digest_file(&worker)?.eq_ignore_ascii_case(&inventory.executable_sha256) {
        return Err(invalid(
            "The uninstall worker belongs to a different package.",
        ));
    }
    require_single_entry_point(&root, &exe_name)?;
    inventory.verify_files(&root, &exe_name, true)?;
    let mut files = installed_files(&inventory, &exe_name)?;
    files.retain(|name| root.join(name).exists());
    let data = root.join("data");
    let mut directories = BTreeSet::new();
    if remove_data && plain_path(&data, true)? {
        check_profile_tree(&data)?;
        directories.insert(PathBuf::from("data"));
        files.push(PathBuf::from("data"));
    }
    close_installed_processes(&root.join(&exe_name), true)?;

    let removed = root.join(format!(".windowdock-uninstall-{}", Uuid::new_v4().simple()));
    fs::create_dir(&removed)?;
    let mut moved = Vec::new();
    let result = relocate(&root, &removed, &files, &directories, &mut moved);
    if let Err(error) = result {
        return Err(recover(
            error,
            &removed,
            [(&removed, &root, moved.as_slice())],
            &directories,
        ));
    }
    remove_private_stage(&root, &removed, ".windowdock-uninstall-")?;
    remove_empty_parents(&root, &files);
    println!("WindowDock removed from {}", root.display());
    Ok(())
}

fn migrate(executable: &Path) -> io::Result<PathBuf> {
    let source_exe = std::env::current_exe()?;
    let (source, source_name, _source_pins) = pin_installation(&source_exe)?;
    let (root, exe_name, _target_pins) = pin_installation(executable)?;
    if normalized(&root) == normalized(&source) {
        return Err(invalid(
            "Extract the Rust package to a separate directory before migrating.",
        ));
    }
    let _lock = install_lock(&root)?;
    let old = FileInventory::read(&root)?;
    let incoming = FileInventory::read(&source)?;
    if incoming.runtime.as_deref() != Some("rust")
        || old.runtime.is_some()
        || !old.files.iter().any(|name| name == "WindowDock.dll")
    {
        return Err(invalid(
            "Choose an extracted Rust package and an existing .NET portable installation.",
        ));
    }
    incoming.verify_files(&source, &source_name, false)?;
    require_single_entry_point(&root, &exe_name)?;
    old.verify_files(&root, &exe_name, false)?;
    for folder in [&source, &root] {
        verify_hook_manifest(&folder.join(INTEGRATION_NAME))?;
    }
    if !supported_migration_version(&root.join(&exe_name), &source.join(&source_name))? {
        return Err(invalid(
            "Use a Rust build with a version at least as new as the existing installation.",
        ));
    }
    close_installed_processes(&root.join(&exe_name), false)?;

    let old_paths = installed_files(&old, &exe_name)?;
    let new_paths = installed_files(&incoming, &exe_name)?;
    let known: BTreeSet<_> = old_paths.iter().map(|name| normalized(name)).collect();
    for name in &new_paths {
        crate::archive::verify_parents(&root, &root.join(name))?;
        if plain_path(&root.join(name), false)? && !known.contains(&normalized(name)) {
            return Err(invalid(format!(
                "The new package would overwrite an unlisted file: {}.",
                name.display()
            )));
        }
    }

    let backup = root.join(format!(
        ".windowdock-legacy-backup-{}",
        Uuid::new_v4().simple()
    ));
    fs::create_dir(&backup)?;
    let before = backup.join("previous");
    let replacement = backup.join("replacement");
    fs::create_dir(&before)?;
    fs::create_dir(&replacement)?;
    let guard = pin_directory(&backup)?;
    let mut replaced = Vec::new();
    let mut saved = Vec::new();
    let result = (|| {
        for path in &new_paths {
            let input_path = if path == &exe_name {
                &source_name
            } else {
                path
            };
            let destination = replacement.join(path);
            let directory = destination.parent().expect("stage path has a parent");
            let _pins = pin_parents(
                &replacement,
                directory.strip_prefix(&replacement).map_err(invalid)?,
                true,
            )?;
            copy_durable(&source.join(input_path), &destination)?;
        }
        let copied = FileInventory::read(&replacement)?;
        copied.verify_files(&replacement, &exe_name, false)?;
        relocate(&root, &before, &old_paths, &BTreeSet::new(), &mut saved)?;
        // Put the new executable in place last. Other processes attempting to
        // start it during this transaction also observe the installation lock.
        for path in new_paths
            .iter()
            .filter(|path| *path != &exe_name)
            .chain([&exe_name])
        {
            move_entry(&replacement, &root, path, false)?;
            replaced.push(path.to_path_buf());
        }
        Ok(())
    })();
    drop(guard);
    if let Err(error) = result {
        return Err(recover(
            error,
            &backup,
            [
                (&root, &replacement, replaced.as_slice()),
                (&before, &root, saved.as_slice()),
            ],
            &BTreeSet::new(),
        ));
    }
    let _ = remove_private_stage(&backup, &replacement, "replacement");
    remove_empty_parents(&root, &old_paths);
    Ok(before)
}

fn supported_migration_version(old: &Path, new: &Path) -> io::Result<bool> {
    use crate::release::package_version;
    let old = package_version(&product_version(old)?);
    let new = package_version(&product_version(new)?);
    Ok(old.zip(new).is_some_and(|(old, new)| old <= new))
}

pub(crate) fn pin_installation(executable: &Path) -> io::Result<(PathBuf, PathBuf, Vec<File>)> {
    let executable = std::path::absolute(executable)?;
    let name = executable
        .file_name()
        .and_then(OsStr::to_str)
        .filter(|name| valid_windows_name(name) && name.to_ascii_lowercase().ends_with(".exe"))
        .ok_or_else(|| invalid("Choose the installed WindowDock executable."))?;
    let root = executable
        .parent()
        .filter(|path| path.file_name().is_some())
        .ok_or_else(|| invalid("The install must be in its own directory."))?;
    if root
        .components()
        .any(|component| component == Component::ParentDir)
    {
        return Err(invalid(
            "Choose the absolute path to the install directory.",
        ));
    }
    let ancestors: Vec<_> = root.ancestors().collect();
    // Pin each directory until the operation completes so an ancestor cannot
    // move out from under the package paths on Windows.
    let guards: Vec<_> = ancestors
        .into_iter()
        .rev()
        .map(pin_directory)
        .collect::<io::Result<_>>()?;
    Ok((root.canonicalize()?, name.into(), guards))
}

pub(crate) fn installed_files(
    inventory: &FileInventory,
    executable: &Path,
) -> io::Result<Vec<PathBuf>> {
    let mut files = inventory.paths()?;
    let executable_key = normalized(executable);
    if executable_key != EXE_NAME.to_ascii_uppercase()
        && files.iter().any(|path| normalized(path) == executable_key)
    {
        return Err(invalid(
            "The renamed executable conflicts with another packaged file.",
        ));
    }
    files.retain(|path| path != Path::new(EXE_NAME));
    files.insert(0, executable.into());
    files.push(INVENTORY_NAME.into());
    Ok(files)
}

pub(crate) fn require_single_entry_point(root: &Path, executable: &Path) -> io::Result<()> {
    if normalized(executable) != EXE_NAME.to_ascii_uppercase()
        && plain_path(&root.join(EXE_NAME), false)?
    {
        return Err(invalid(
            "Several WindowDock executables share this folder. Put each copy in its own folder.",
        ));
    }
    Ok(())
}

fn check_profile_tree(directory: &Path) -> io::Result<()> {
    let mut directories = vec![directory.to_path_buf()];
    while let Some(directory) = directories.pop() {
        if !plain_path(&directory, true)? {
            continue;
        }
        for entry in directory.read_dir()? {
            let path = entry?.path();
            if fs::symlink_metadata(&path)?.is_dir() {
                directories.push(path);
            } else {
                plain_path(&path, false)?;
            }
        }
    }
    Ok(())
}

fn relocate(
    source: &Path,
    target: &Path,
    files: &[PathBuf],
    directories: &BTreeSet<PathBuf>,
    moved: &mut Vec<PathBuf>,
) -> io::Result<()> {
    for relative in files {
        move_entry(source, target, relative, directories.contains(relative))?;
        moved.push(relative.clone());
    }
    Ok(())
}

fn move_entry(source: &Path, target: &Path, relative: &Path, directory: bool) -> io::Result<()> {
    let input = source.join(relative);
    let destination = target.join(relative);
    let from = relative.parent().expect("relative entry has a parent");
    let _source_pins = pin_parents(source, from, false)?;
    let _target_pins = pin_parents(target, from, true)?;
    if !plain_path(&input, directory)? {
        return Err(invalid(
            "A package entry disappeared before it could be moved.",
        ));
    }
    move_new(&input, &destination)
}

fn pin_parents(root: &Path, parent: &Path, create: bool) -> io::Result<Vec<File>> {
    let mut path = root.to_path_buf();
    let mut pins = vec![pin_directory(root)?];
    for component in parent.components() {
        path.push(component);
        match pin_directory(&path) {
            Ok(pin) => pins.push(pin),
            Err(error) if create && error.kind() == io::ErrorKind::NotFound => {
                match fs::create_dir(&path) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(error) => return Err(error),
                }
                pins.push(pin_directory(&path)?);
            }
            Err(error) => return Err(error),
        }
    }
    Ok(pins)
}

fn recover<const N: usize>(
    reason: io::Error,
    stage: &Path,
    moves: [(&Path, &Path, &[PathBuf]); N],
    directories: &BTreeSet<PathBuf>,
) -> io::Error {
    for (from, to, entries) in moves {
        for entry in entries.iter().rev() {
            if let Err(error) = move_entry(from, to, entry, directories.contains(entry)) {
                return io::Error::other(format!(
                    "{reason}\nRollback stopped: {error}. Recovery files remain in {}.",
                    stage.display()
                ));
            }
        }
    }
    match (stage.parent(), stage.file_name().and_then(OsStr::to_str)) {
        (Some(parent), Some(leaf)) if remove_private_stage(parent, stage, leaf).is_ok() => reason,
        _ => io::Error::other(format!(
            "{reason}\nStaging files remain in {}.",
            stage.display()
        )),
    }
}

fn remove_private_stage(parent: &Path, stage: &Path, prefix: &str) -> io::Result<()> {
    if !plain_path(stage, true)? {
        return Ok(());
    }
    let stage = stage.canonicalize()?;
    if stage.parent() != Some(parent)
        || !stage
            .file_name()
            .and_then(OsStr::to_str)
            .is_some_and(|name| name.starts_with(prefix))
    {
        return Err(invalid(
            "The package stage is outside its expected directory.",
        ));
    }
    fs::remove_dir_all(&stage).map_err(|error| {
        io::Error::other(format!(
            "Could not remove the package stage at {}. {error}",
            stage.display()
        ))
    })
}

fn remove_empty_parents(root: &Path, files: &[PathBuf]) {
    let mut folders: Vec<_> = files
        .iter()
        .flat_map(|file| file.ancestors().skip(1))
        .filter(|folder| folder != &Path::new(""))
        .collect();
    folders
        .sort_unstable_by_key(|folder| (std::cmp::Reverse(folder.components().count()), *folder));
    folders.dedup();
    for folder in folders {
        let directory = root.join(folder);
        if plain_path(&directory, true).unwrap_or(false) {
            let _ = fs::remove_dir(directory);
        }
    }
}
