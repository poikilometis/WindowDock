#[cfg(windows)]
use std::collections::HashSet;
#[cfg(windows)]
use std::time::Duration;
use std::{fs, io, path::Path};
#[cfg(windows)]
use std::{
    fs::{File, OpenOptions},
    io::Write,
    path::PathBuf,
};

#[cfg(windows)]
use crate::archive::{
    StagedPackage, create_plain_directories, normalized, open_plain, valid_windows_name,
};
use crate::archive::{plain_path, read_file_bounded};
#[cfg(windows)]
use crate::release::bounded_utf16;
use crate::release::{UpdateNotes, invalid};
#[cfg(windows)]
use crate::win32::move_new;

#[cfg(windows)]
const PROFILE_FILES: &[&str] = &[
    "settings.json",
    "groups.json",
    "settings.json.bak",
    "groups.json.bak",
    "update-notes.json",
];
const NOTES_FILE: &str = "update-notes.json";
const FAILURE_FILE: &str = "update-failed.txt";

#[cfg(windows)]
#[derive(Debug)]
struct Backup {
    original: PathBuf,
    saved: Option<PathBuf>,
}

#[cfg(windows)]
#[derive(Debug)]
struct Change {
    source: PathBuf,
    backup: Backup,
}

#[cfg(windows)]
#[derive(Debug)]
pub(crate) struct Deployment {
    root: PathBuf,
    profile: PathBuf,
    program: Vec<Change>,
    settings: Vec<Backup>,
    applied: usize,
    wrote_notes: bool,
}

#[cfg(windows)]
impl Deployment {
    pub(crate) fn prepare(
        root: &Path,
        profile: &Path,
        job: &Path,
        executable: &str,
        payload: &StagedPackage,
        installed_files: &[PathBuf],
    ) -> io::Result<Self> {
        if !valid_windows_name(executable) || !executable.to_ascii_lowercase().ends_with(".exe") {
            return Err(invalid(
                "The current WindowDock executable name is invalid.",
            ));
        }
        let root = root.canonicalize()?;
        let profile = resolve_profile(profile)?;
        let profile_name = normalized(&profile);
        if normalized(&root) == profile_name {
            return Err(invalid(
                "The profile needs its own directory for portable updates.",
            ));
        }
        let job = job.canonicalize()?;
        let saved_program = job.join("saved-program");
        let saved_profile = job.join("saved-profile");
        let mut files = payload.files.iter().collect::<Vec<_>>();
        files.sort_by_key(|file| file.as_path() == Path::new("WindowDock.exe"));
        let installed_files: HashSet<_> = installed_files
            .iter()
            .map(|path| normalized(path))
            .collect();
        let mut targets = HashSet::new();
        let mut program = Vec::with_capacity(files.len());
        for source in files {
            let relative = if source.as_path() == Path::new("WindowDock.exe") {
                Path::new(executable)
            } else {
                source
            };
            let target = root.join(relative);
            let target_name = normalized(&target);
            if target_name == profile_name
                || target_name
                    .strip_prefix(&profile_name)
                    .is_some_and(|tail| tail.starts_with('/'))
                || !targets.insert(target_name)
            {
                return Err(invalid(
                    "An update file would overwrite the profile or conflicts with the executable.",
                ));
            }
            require_parent_directories(&root, &target)?;
            let present = plain_path(&target, false)?;
            if present && !installed_files.contains(&normalized(relative)) {
                return Err(invalid(format!(
                    "The update would overwrite an unlisted file: {}.",
                    relative.display()
                )));
            }
            let source = payload.directory.join(source);
            if !plain_path(&source, false)? {
                return Err(invalid("A staged update file disappeared."));
            }
            program.push(Change {
                source,
                backup: Backup {
                    original: target,
                    saved: present.then(|| saved_program.join(relative)),
                },
            });
        }
        let mut settings = Vec::new();
        for name in PROFILE_FILES {
            let path = profile.join(name);
            let present = plain_path(&path, false)?;
            settings.push(Backup {
                original: path,
                saved: present.then(|| saved_profile.join(name)),
            });
        }

        fs::create_dir(&saved_program)?;
        fs::create_dir(&saved_profile)?;
        for (root, backup) in program
            .iter()
            .map(|change| (&saved_program, &change.backup))
            .chain(settings.iter().map(|backup| (&saved_profile, backup)))
        {
            if let Some(saved) = &backup.saved {
                create_plain_directories(root, saved.parent().expect("backup has a parent"))?;
                copy_durable(&backup.original, saved)?;
            }
        }
        Ok(Self {
            root,
            profile,
            program,
            settings,
            applied: 0,
            wrote_notes: false,
        })
    }

    pub(crate) fn deploy(&mut self, notes: &UpdateNotes) -> io::Result<()> {
        if !notes.valid() {
            return Err(invalid("The new release notes are invalid."));
        }
        for change in &self.program {
            require_parent_directories(&self.root, &change.backup.original)?;
            let target = &change.backup.original;
            create_plain_directories(
                &self.root,
                target.parent().expect("installed file has a parent"),
            )?;
            install_file(&change.source, target, change.backup.saved.is_some())?;
            self.applied += 1;
        }
        self.wrote_notes = true;
        write_atomic(&self.profile.join(NOTES_FILE), &serde_json::to_vec(notes)?)?;
        Ok(())
    }

    pub(crate) fn rollback(&self) -> io::Result<()> {
        let mut failures = Vec::new();
        for change in self.program[..self.applied].iter().rev() {
            if let Err(error) = restore(&self.root, &change.backup) {
                failures.push(error.to_string());
            }
        }
        if self.wrote_notes {
            for backup in &self.settings {
                if let Err(error) = restore(&self.profile, backup) {
                    failures.push(error.to_string());
                }
            }
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(io::Error::other(failures.join("\n")))
        }
    }
}

#[cfg(windows)]
fn restore(root: &Path, backup: &Backup) -> io::Result<()> {
    require_parent_directories(root, &backup.original)?;
    if let Some(saved) = &backup.saved {
        install_file(saved, &backup.original, true)
    } else if plain_path(&backup.original, false)? {
        fs::remove_file(&backup.original)
    } else {
        Ok(())
    }
}

#[cfg(windows)]
fn require_parent_directories(root: &Path, target: &Path) -> io::Result<()> {
    let parents = target
        .parent()
        .ok_or_else(|| invalid("The update path has no parent."))?;
    let relative = parents.strip_prefix(root).map_err(invalid)?;
    let mut path = root.to_owned();
    for part in relative.components() {
        path.push(part);
        plain_path(&path, true)?;
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) fn resolve_profile(profile: &Path) -> io::Result<PathBuf> {
    if !profile.is_absolute() {
        return Err(invalid(
            "The portable update profile requires an absolute path.",
        ));
    }
    if !profile.exists() {
        fs::create_dir_all(profile)?;
    }
    let profile = profile.canonicalize()?;
    if !plain_path(&profile, true)? {
        return Err(invalid(
            "The portable update profile directory is unavailable.",
        ));
    }
    Ok(profile)
}

#[cfg(windows)]
pub(crate) fn record_failure(profile: &Path, message: &str) -> io::Result<()> {
    let profile = resolve_profile(profile)?;
    write_atomic(
        &profile.join(FAILURE_FILE),
        bounded_utf16(message, 25_000).as_bytes(),
    )
}

pub fn read_failure(profile: &Path) -> io::Result<Option<String>> {
    let path = profile.join(FAILURE_FILE);
    if !plain_path(&path, false)? {
        return Ok(None);
    }
    let bytes = read_file_bounded(&path, 128 * 1024)?;
    fs::remove_file(path)?;
    String::from_utf8(bytes).map(Some).map_err(invalid)
}

pub fn take_notes(profile: &Path, current_version: &str) -> io::Result<Option<UpdateNotes>> {
    let path = profile.join(NOTES_FILE);
    if !plain_path(&path, false)? {
        return Ok(None);
    }
    let notes: UpdateNotes = serde_json::from_slice(&read_file_bounded(&path, 256 * 1024)?)?;
    if !notes.valid() {
        return Err(invalid("The saved release notes are invalid."));
    }
    fs::remove_file(path)?;
    Ok((notes.version == current_version).then_some(notes))
}

#[cfg(windows)]
pub(crate) fn copy_durable(source: &Path, target: &Path) -> io::Result<()> {
    let mut input = open_plain(source)?;
    let mut output = create_new(target)?;
    io::copy(&mut input, &mut output)?;
    output.sync_all()?;
    Ok(())
}

#[cfg(windows)]
fn install_file(source: &Path, target: &Path, replace_existing: bool) -> io::Result<()> {
    let mut source = open_plain(source)?;
    write_atomic_with(target, replace_existing, |output| {
        io::copy(&mut source, output).map(|_| ())
    })
}

#[cfg(windows)]
pub(crate) fn write_atomic(target: &Path, bytes: &[u8]) -> io::Result<()> {
    write_atomic_with(target, true, |file| file.write_all(bytes))
}

#[cfg(windows)]
fn write_atomic_with(
    target: &Path,
    replace_existing: bool,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    plain_path(target, false)?;
    let name = target
        .file_name()
        .ok_or_else(|| invalid("The update file has no name."))?;
    let mut temporary = name.to_os_string();
    temporary.push(format!(".{}.tmp", uuid::Uuid::new_v4().simple()));
    let temporary = target.with_file_name(temporary);
    let mut output = create_new(&temporary)?;
    let cleanup = TempFile(temporary);
    let written = write(&mut output).and_then(|()| output.sync_all());
    drop(output);
    written?;
    if !replace_existing {
        return move_new(&cleanup.0, target);
    }
    for step in 0..=12 {
        plain_path(target, false)?;
        match fs::rename(&cleanup.0, target) {
            Ok(()) => return Ok(()),
            Err(error) if step == 12 || !retryable(&error) => return Err(error),
            Err(_) => std::thread::sleep(Duration::from_millis(200)),
        }
    }
    unreachable!()
}

#[cfg(windows)]
fn retryable(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::PermissionDenied
        || error
            .raw_os_error()
            .is_some_and(|error| matches!(error, 32 | 33))
}

#[cfg(windows)]
fn create_new(path: &Path) -> io::Result<File> {
    OpenOptions::new().write(true).create_new(true).open(path)
}

#[cfg(windows)]
struct TempFile(PathBuf);

#[cfg(windows)]
impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    fn write_fixture(path: &Path, contents: &str) {
        fs::write(path, contents.as_bytes()).unwrap();
    }

    #[test]
    fn failed_replacement_restores_program_and_only_managed_profile_files() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path();
        let job = root.join("fixture-job");
        let profile = root.join("private-profile");
        let payload = job.join("incoming");
        fs::create_dir_all(&payload).unwrap();
        fs::create_dir(&profile).unwrap();
        write_fixture(&root.join("renamed.exe"), "old executable");
        write_fixture(&root.join("core.dll"), "old library");
        write_fixture(&root.join("private.txt"), "keep program");
        write_fixture(&profile.join("settings.json"), "old settings");
        write_fixture(&profile.join("groups.json.bak"), "old backup");
        write_fixture(&profile.join("local-session.json"), "keep profile");
        write_fixture(&payload.join("WindowDock.exe"), "new executable");
        write_fixture(&payload.join("core.dll"), "new library");
        write_fixture(&payload.join("new.txt"), "newly introduced");
        let staged = StagedPackage {
            directory: payload,
            files: ["WindowDock.exe", "core.dll", "new.txt"]
                .into_iter()
                .map(PathBuf::from)
                .collect(),
        };
        let installed = ["renamed.exe".into(), "core.dll".into()];
        let mut transaction =
            Deployment::prepare(root, &profile, &job, "renamed.exe", &staged, &installed).unwrap();
        let notes = UpdateNotes {
            version: "0.4.0".into(),
            notes: "Release fixture".into(),
        };
        transaction.deploy(&notes).unwrap();
        assert_eq!(
            fs::read(root.join("renamed.exe")).unwrap(),
            b"new executable"
        );
        assert!(!root.join("WindowDock.exe").exists());
        assert!(root.join("new.txt").exists());
        let published: UpdateNotes =
            serde_json::from_slice(&fs::read(profile.join(NOTES_FILE)).unwrap()).unwrap();
        assert_eq!(published, notes);

        write_fixture(
            &profile.join("settings.json"),
            "replacement startup migrated settings",
        );
        write_fixture(
            &profile.join("groups.json"),
            "replacement startup generated groups",
        );
        transaction.rollback().unwrap();
        assert_eq!(
            fs::read(root.join("renamed.exe")).unwrap(),
            b"old executable"
        );
        assert_eq!(fs::read(root.join("core.dll")).unwrap(), b"old library");
        assert!(!root.join("new.txt").exists());
        assert!(!profile.join("groups.json").exists());
        assert!(!profile.join(NOTES_FILE).exists());
        assert_eq!(
            fs::read(profile.join("settings.json")).unwrap(),
            b"old settings"
        );
        assert_eq!(
            fs::read(profile.join("groups.json.bak")).unwrap(),
            b"old backup"
        );
        assert_eq!(fs::read(root.join("private.txt")).unwrap(), b"keep program");
        assert_eq!(
            fs::read(profile.join("local-session.json")).unwrap(),
            b"keep profile"
        );
    }

    #[test]
    fn installation_preflight_rejects_profile_overlap_and_conflicting_destination_folders() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path();
        let job = root.join("fixture-job");
        let profile = root.join("private-profile");
        let payload = job.join("incoming");
        fs::create_dir_all(payload.join("private-profile")).unwrap();
        fs::create_dir(&profile).unwrap();
        write_fixture(&root.join("WindowDock.exe"), "old executable");
        write_fixture(&profile.join("other.txt"), "private");
        write_fixture(&payload.join("WindowDock.exe"), "new executable");
        write_fixture(
            &payload.join("private-profile/other.txt"),
            "unexpected update content",
        );
        let stage = StagedPackage {
            directory: payload.clone(),
            files: ["WindowDock.exe", "private-profile/other.txt"]
                .into_iter()
                .map(PathBuf::from)
                .collect(),
        };
        let installed = ["WindowDock.exe".into()];
        assert!(
            Deployment::prepare(root, &profile, &job, "WindowDock.exe", &stage, &installed)
                .is_err()
        );
        assert_eq!(fs::read(profile.join("other.txt")).unwrap(), b"private");

        write_fixture(&root.join("assets"), "an unrelated user file");
        fs::create_dir(payload.join("assets")).unwrap();
        write_fixture(&payload.join("assets/file"), "staged asset");
        let stage = StagedPackage {
            directory: payload,
            files: ["WindowDock.exe", "assets/file"]
                .into_iter()
                .map(PathBuf::from)
                .collect(),
        };
        assert!(
            Deployment::prepare(root, &profile, &job, "WindowDock.exe", &stage, &installed)
                .is_err()
        );
        assert_eq!(
            fs::read(root.join("WindowDock.exe")).unwrap(),
            b"old executable"
        );
        assert_eq!(
            fs::read(root.join("assets")).unwrap(),
            b"an unrelated user file"
        );
        assert!(!job.join("saved-program").exists());
    }

    #[test]
    fn update_leaves_an_unlisted_file_at_a_new_destination_untouched() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path();
        let job = root.join("fixture-job");
        let profile = root.join("profile");
        let payload = job.join("incoming");
        fs::create_dir_all(&payload).unwrap();
        fs::create_dir(&profile).unwrap();
        write_fixture(&root.join("WindowDock.exe"), "old executable");
        write_fixture(&payload.join("WindowDock.exe"), "new executable");
        write_fixture(&payload.join("new.txt"), "added by update");
        let foreign_file = root.join("new.txt");
        write_fixture(&foreign_file, "user-owned file");
        let stage = StagedPackage {
            directory: payload,
            files: vec!["WindowDock.exe".into(), "new.txt".into()],
        };
        let installed = ["WindowDock.exe".into()];
        let prepare =
            || Deployment::prepare(root, &profile, &job, "WindowDock.exe", &stage, &installed);
        assert!(prepare().unwrap_err().to_string().contains("unlisted file"));
        assert_eq!(fs::read(&foreign_file).unwrap(), b"user-owned file");

        fs::remove_file(&foreign_file).unwrap();
        let mut transaction = prepare().unwrap();
        write_fixture(&foreign_file, "created during update");
        let notes = UpdateNotes {
            version: "0.4.0".into(),
            notes: "Release fixture".into(),
        };
        assert!(transaction.deploy(&notes).is_err());
        transaction.rollback().unwrap();
        assert_eq!(fs::read(&foreign_file).unwrap(), b"created during update");
        assert_eq!(
            fs::read(root.join("WindowDock.exe")).unwrap(),
            b"old executable"
        );
        assert!(!profile.join(NOTES_FILE).exists());
    }
}
