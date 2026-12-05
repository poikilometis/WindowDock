use std::{
    fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    Groups, Settings,
    model::{GROUPS_VERSION, SETTINGS_VERSION},
    new_id,
    reset::is_simple_uuid,
};

use super::{
    GROUPS_FILE, ProfileError, Replacement, SAVE_JOURNAL, SETTINGS_FILE, StagedFile, disk_error,
    invalid_document, plain_path, read_bounded_document, read_document, stage_bytes,
    stage_document, suffix,
};

const VERSION: i32 = 2;
const JOURNAL_LIMIT: u64 = 4_096;
const RECOVERY_ADVICE: &str = "Keep a copy of this folder and restore settings.json and groups.json from the same backup, or launch WindowDock with --data-dir pointing to a separate profile.";

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct SaveJournal {
    version: i32,
    #[serde(default)]
    rollback: bool,
    settings: Entry,
    groups: Entry,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct Entry {
    staged: String,
    retention: Option<String>,
    digest: [u8; 32],
    #[serde(default)]
    previous: Previous,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub(super) enum Previous {
    #[default]
    Unknown,
    Absent,
    Verified([u8; 32]),
}

impl Previous {
    pub(super) fn verified(bytes: &[u8]) -> Self {
        Self::Verified(hash(bytes))
    }
}

impl From<&Replacement> for Entry {
    fn from(value: &Replacement) -> Self {
        let name = |path: &Path| {
            path.file_name()
                .expect("generated profile filename")
                .to_string_lossy()
                .into_owned()
        };
        Self {
            staged: name(&value.staged.0),
            retention: value.retention.as_deref().map(name),
            digest: value.digest,
            previous: value.previous,
        }
    }
}

pub(super) fn commit(
    directory: &Path,
    mut settings: Replacement,
    mut groups: Replacement,
) -> Result<(), ProfileError> {
    let path = directory.join(SAVE_JOURNAL);
    let journal = SaveJournal {
        version: VERSION,
        rollback: false,
        settings: Entry::from(&settings),
        groups: Entry::from(&groups),
    };
    stage_document(&path, &journal, JOURNAL_LIMIT)?.commit()?;
    // The pair is recoverable once the journal is visible. Keep uncommitted
    // staging files across an I/O failure to complete the remaining replacement.
    settings.staged.1 = false;
    groups.staged.1 = false;
    commit_documents([Some(settings), Some(groups)], &path)
}

pub(super) fn finish(directory: &Path) -> Result<(), ProfileError> {
    let path = directory.join(SAVE_JOURNAL);
    if !plain_path(&path, false)? {
        return Ok(());
    }
    let (mut journal, _) = read_bounded_document::<SaveJournal>(&path, VERSION, JOURNAL_LIMIT)
        .map_err(|error| match error {
            ProfileError::Invalid { source, .. } => {
                invalid_document(&path, format!("{source}. {RECOVERY_ADVICE}"))
            }
            error => error,
        })?
        .ok_or_else(|| invalid_document(&path, "The pending profile save disappeared."))?;
    if !matches!(journal.version, 1 | VERSION) || journal.version == 1 && journal.rollback {
        return Err(invalid_document(&path, "Invalid profile save version."));
    }
    let forward_error = if journal.rollback {
        None
    } else {
        let next = (|| {
            Ok([
                journal
                    .settings
                    .prepare::<Settings>(&path, SETTINGS_FILE, SETTINGS_VERSION)?,
                journal
                    .groups
                    .prepare::<Groups>(&path, GROUPS_FILE, GROUPS_VERSION)?,
            ])
        })();
        match next {
            Ok(documents) => return commit_documents(documents, &path),
            Err(error @ ProfileError::Invalid { .. }) => Some(error),
            Err(error) => return Err(error),
        }
    };

    let old_pair = (|| {
        if journal.version != VERSION {
            return Err(invalid_document(
                &path,
                "This save predates verification of the previous profile.",
            ));
        }
        Ok([
            journal.settings.prepare_rollback::<Settings>(
                &path,
                SETTINGS_FILE,
                SETTINGS_VERSION,
            )?,
            journal
                .groups
                .prepare_rollback::<Groups>(&path, GROUPS_FILE, GROUPS_VERSION)?,
        ])
    })()
    .map_err(|error| unable_to_recover(&path, forward_error, error))?;

    if !journal.rollback {
        journal.rollback = true;
        stage_document(&path, &journal, JOURNAL_LIMIT)?.commit()?;
    }
    for action in old_pair.into_iter().flatten() {
        match action {
            Rollback::Replace(document) => document.commit()?,
            Rollback::Archive { target, retained } => {
                fs::rename(&target, retained).map_err(|error| disk_error(&target, error))?;
            }
        }
    }
    fs::remove_file(&path).map_err(|error| disk_error(&path, error))?;
    eprintln!(
        "WindowDock profile: Restored the previous verified profile after an interrupted save."
    );
    Ok(())
}

fn unable_to_recover(
    path: &Path,
    cause: Option<ProfileError>,
    backup: ProfileError,
) -> ProfileError {
    ProfileError::Recovery {
        primary: Box::new(
            cause.unwrap_or_else(|| invalid_document(path, "Profile rollback was interrupted.")),
        ),
        backup: Box::new(invalid_document(
            path,
            format!("The previous profile pair cannot be verified ({backup}). {RECOVERY_ADVICE}"),
        )),
    }
}

enum Rollback {
    Replace(Replacement),
    Archive { target: PathBuf, retained: PathBuf },
}

fn commit_documents(
    documents: [Option<Replacement>; 2],
    journal_path: &Path,
) -> Result<(), ProfileError> {
    for document in documents.into_iter().flatten() {
        document.commit()?;
    }
    fs::remove_file(journal_path).map_err(|error| disk_error(journal_path, error))
}

impl Entry {
    fn target(&self, journal: &Path, name: &str) -> Result<PathBuf, ProfileError> {
        if !related_name(&self.staged, name, ".tmp-")
            || self.retention.as_deref().is_some_and(|backup| {
                backup != format!("{name}.bak") && !related_name(backup, name, ".invalid-")
            })
        {
            return Err(invalid_document(
                journal,
                "Invalid profile save file reference.",
            ));
        }
        Ok(journal.with_file_name(name))
    }

    fn prepare<T: serde::de::DeserializeOwned>(
        &self,
        journal: &Path,
        name: &str,
        supported: i32,
    ) -> Result<Option<Replacement>, ProfileError> {
        let target = self.target(journal, name)?;
        let staged = journal.with_file_name(&self.staged);
        let mut retention = self
            .retention
            .as_ref()
            .map(|file| journal.with_file_name(file));
        let target_exists = plain_path(&target, false)?;
        match read_document::<T>(&target, supported) {
            Ok(Some((_, bytes))) => {
                let digest = hash(&bytes);
                if digest == self.digest {
                    return Ok(None);
                }
                if self.previous != Previous::Unknown && self.previous != Previous::Verified(digest)
                {
                    return Err(invalid_document(
                        &target,
                        "The profile file changed after the interrupted save.",
                    ));
                }
            }
            Ok(None) => {}
            Err(ProfileError::Invalid { .. }) => {
                // Preserve both the corrupt primary and any usable previous backup.
                if retention.is_some() {
                    retention = Some(archive_path(&target));
                }
            }
            Err(error) => return Err(error),
        }
        if !plain_path(&staged, false)? {
            return Err(invalid_document(
                &staged,
                "The staged profile file is missing.",
            ));
        }
        let contents = read_document::<T>(&staged, supported).map_err(|error| match error {
            ProfileError::NewerVersion { .. } => invalid_document(&staged, error),
            error => error,
        })?;
        if contents.is_none_or(|(_, bytes)| hash(&bytes) != self.digest) {
            return Err(invalid_document(
                &staged,
                "The staged profile file changed.",
            ));
        }
        if let Some(backup) = &retention {
            plain_path(backup, false)?;
            if backup
                .extension()
                .is_some_and(|extension| extension == "bak")
                && let Err(error @ (ProfileError::NewerVersion { .. } | ProfileError::Io { .. })) =
                    read_document::<T>(backup, supported)
            {
                return Err(error);
            }
        }
        Ok(Some(Replacement {
            target,
            retention,
            staged: StagedFile(staged, false),
            existing: target_exists,
            digest: self.digest,
            previous: self.previous,
        }))
    }

    fn prepare_rollback<T: serde::de::DeserializeOwned>(
        &self,
        journal: &Path,
        name: &str,
        supported: i32,
    ) -> Result<Option<Rollback>, ProfileError> {
        let target = self.target(journal, name)?;
        let backup = suffix(&target, ".bak");
        let exists = plain_path(&target, false)?;
        let current = match read_document::<T>(&target, supported) {
            Ok(document) => document.map(|(_, bytes)| hash(&bytes)),
            Err(ProfileError::Invalid { .. }) => None,
            Err(error) => return Err(error),
        };
        match self.previous {
            Previous::Verified(digest) => {
                if current == Some(digest) {
                    return Ok(None);
                }
                if current.is_some_and(|value| value != self.digest) {
                    return Err(invalid_document(
                        &target,
                        "The profile file changed after the interrupted save.",
                    ));
                }
                if !plain_path(&backup, false)? {
                    return Err(invalid_document(
                        &backup,
                        "The previous profile file is missing.",
                    ));
                }
                let (_, bytes) = read_document::<T>(&backup, supported)?
                    .filter(|(_, bytes)| hash(bytes) == digest)
                    .ok_or_else(|| {
                        invalid_document(
                            &backup,
                            "The backup does not match the previous saved file.",
                        )
                    })?;
                let retained = exists.then(|| archive_path(&target));
                stage_bytes(&target, &bytes, exists, retained)
                    .map(Rollback::Replace)
                    .map(Some)
            }
            Previous::Absent if !plain_path(&backup, false)? => {
                if !exists {
                    return Ok(None);
                }
                if current != Some(self.digest) {
                    return Err(invalid_document(
                        &target,
                        "An unexpected profile file prevents restoring its prior absence.",
                    ));
                }
                Ok(Some(Rollback::Archive {
                    retained: archive_path(&target),
                    target,
                }))
            }
            _ => Err(invalid_document(
                &target,
                "No verified previous profile file is available.",
            )),
        }
    }
}

fn archive_path(target: &Path) -> PathBuf {
    suffix(target, &format!(".invalid-{}", new_id()))
}

fn hash(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

fn related_name(candidate: &str, filename: &str, marker: &str) -> bool {
    candidate
        .strip_prefix(filename)
        .and_then(|suffix| suffix.strip_prefix(marker))
        .is_some_and(is_simple_uuid)
}
