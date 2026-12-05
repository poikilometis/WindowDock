use std::{fs, path::Path};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    Groups, Settings,
    model::{GROUPS_VERSION, SETTINGS_VERSION},
    reset::is_simple_uuid,
};

use super::{
    GROUPS_FILE, ProfileError, Replacement, SAVE_JOURNAL, SETTINGS_FILE, StagedFile, disk_error,
    invalid_document, plain_path, read_bounded_document, read_document, stage_document,
};

const VERSION: i32 = 1;
const JOURNAL_LIMIT: u64 = 4_096;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct SaveJournal {
    version: i32,
    settings: Entry,
    groups: Entry,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct Entry {
    staged: String,
    retention: Option<String>,
    digest: [u8; 32],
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
    let (journal, _) = read_bounded_document::<SaveJournal>(&path, VERSION, JOURNAL_LIMIT)?
        .ok_or_else(|| invalid_document(&path, "The pending profile save disappeared."))?;
    if journal.version != VERSION {
        return Err(invalid_document(&path, "Invalid profile save version."));
    }
    let settings = journal
        .settings
        .prepare::<Settings>(&path, SETTINGS_FILE, SETTINGS_VERSION)?;
    let groups = journal
        .groups
        .prepare::<Groups>(&path, GROUPS_FILE, GROUPS_VERSION)?;
    commit_documents([settings, groups], &path)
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
    fn prepare<T: serde::de::DeserializeOwned>(
        self,
        journal: &Path,
        name: &str,
        supported: i32,
    ) -> Result<Option<Replacement>, ProfileError> {
        let invalid = || invalid_document(journal, "Invalid profile save file reference.");
        if !related_name(&self.staged, name, ".tmp-")
            || self.retention.as_deref().is_some_and(|backup| {
                backup != format!("{name}.bak") && !related_name(backup, name, ".invalid-")
            })
        {
            return Err(invalid());
        }
        let root = journal.parent().ok_or_else(invalid)?;
        let target = root.join(name);
        let staged = root.join(self.staged);
        let retention = self.retention.map(|file| root.join(file));
        let matches = |bytes: &[u8]| <[u8; 32]>::from(Sha256::digest(bytes)) == self.digest;
        let target_exists = plain_path(&target, false)?;
        let committed = match read_document::<T>(&target, supported) {
            Ok(Some((_, bytes))) => matches(&bytes),
            Ok(None) | Err(ProfileError::Invalid { .. }) => false,
            Err(error) => return Err(error),
        };
        if plain_path(&staged, false)? {
            let (_, bytes) = read_document::<T>(&staged, supported)?
                .ok_or_else(|| invalid_document(&staged, "The staged profile file disappeared."))?;
            if !matches(&bytes) {
                return Err(invalid_document(
                    &staged,
                    "The staged profile file changed.",
                ));
            }
        } else if committed {
            return Ok(None);
        } else {
            return Err(invalid_document(
                &staged,
                "The staged profile file is missing.",
            ));
        }
        if committed {
            fs::remove_file(&staged).map_err(|error| disk_error(&staged, error))?;
            return Ok(None);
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
        }))
    }
}

fn related_name(candidate: &str, filename: &str, marker: &str) -> bool {
    candidate
        .strip_prefix(filename)
        .and_then(|suffix| suffix.strip_prefix(marker))
        .is_some_and(is_simple_uuid)
}
