use std::collections::HashSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::commands::{PLUGIN_MARKER, Target};
use crate::disk::{self, Encoding, MAX_JOURNAL_BYTES, MAX_SETTINGS_BYTES, Snapshot};
use crate::editor::edit_config;
use crate::{HookAction, HookError, HookPreview, Provider, provider_config_path};

const JOURNAL_VERSION: u32 = 1;

/// A project and WindowDock installation selected for hook setup.
pub struct HookSetup {
    project: PathBuf,
    target: Target,
}

impl HookSetup {
    pub fn new(project: &Path, executable: &Path, profile: &Path) -> Result<Self, HookError> {
        let project = disk::absolute(project)?;
        if !project.is_dir() {
            return Err(HookError::new(
                Some(&project),
                "Select an existing project folder",
            ));
        }
        let target = Target::new(&disk::absolute(executable)?, &disk::absolute(profile)?)?;
        Ok(Self { project, target })
    }

    /// Produces the exact settings or plugin text that setup would write.
    pub fn preview(
        &self,
        providers: &[Provider],
        action: HookAction,
    ) -> Result<Vec<HookPreview>, HookError> {
        self.plan(providers, action)
            .map(|plans| plans.into_iter().map(|plan| plan.preview).collect())
    }

    /// Shows the first configured callback in readable form alongside the settings preview.
    pub fn callback_preview(&self, provider: Provider) -> String {
        if provider == Provider::OpenCode {
            self.target.plugin()
        } else {
            self.target.script(provider, provider.events()[0])
        }
    }

    /// Returns the matching built-in adapter as an encoded PowerShell command on
    /// Windows or a shell command on Unix. Project-provided text is never returned.
    pub fn verification_command(&self, provider: Provider) -> Result<Option<String>, HookError> {
        crate::verification::configured_callback(&self.project, &self.target, provider)
    }

    pub fn verification_terminal_command(
        &self,
        provider: Provider,
        test_id: &str,
    ) -> Result<String, HookError> {
        use crate::commands::{path_text, posix_string, powershell_string};
        if Uuid::try_parse(test_id)
            .ok()
            .is_none_or(|id| id.is_nil() || id.simple().to_string() != test_id)
        {
            return Err(HookError::new(None, "The hook test ID is invalid"));
        }
        let project = path_text(&self.project)?;
        let command = if cfg!(windows) {
            format!(
                "& {} --test-agent-hook {} {} {test_id} --data-dir {} | Out-Host",
                powershell_string(self.target.executable()),
                provider.as_str(),
                powershell_string(&project),
                powershell_string(self.target.profile()),
            )
        } else {
            format!(
                "{} --test-agent-hook {} {} {test_id} --data-dir {}",
                posix_string(self.target.executable()),
                provider.as_str(),
                posix_string(&project),
                posix_string(self.target.profile()),
            )
        };
        Ok(command)
    }

    /// Applies setup to the selected providers and returns the number of changed settings files.
    pub fn apply(&self, providers: &[Provider], action: HookAction) -> Result<usize, HookError> {
        if providers.is_empty() {
            return self.plan(providers, action).map(|_| 0);
        }
        let _lock = disk::acquire_lock(&self.project)?;
        let plans = self.plan(providers, action)?;
        let count = plans.iter().filter(|plan| plan.preview.changed).count();
        let mut writes: Vec<_> = plans.into_iter().flat_map(|plan| plan.writes).collect();
        if writes.is_empty() {
            return Ok(0);
        }
        if let Some(ignore) = self.private_state()? {
            writes.insert(0, ignore);
        }
        apply_transaction(&self.project, &writes)?;
        Ok(count)
    }

    fn plan(&self, providers: &[Provider], action: HookAction) -> Result<Vec<Plan>, HookError> {
        if providers.is_empty() && action == HookAction::Install {
            return Err(HookError::new(None, "Select at least one agent"));
        }
        let mut selected = HashSet::new();
        providers
            .iter()
            .copied()
            .filter(|provider| selected.insert(*provider))
            .map(|provider| self.plan_provider(provider, action))
            .collect()
    }

    fn plan_provider(&self, provider: Provider, action: HookAction) -> Result<Plan, HookError> {
        let config = Snapshot::load(
            &self.project,
            Path::new(provider_config_path(provider)),
            MAX_SETTINGS_BYTES,
        )?;
        let relative = format!(".windowdock/integrations/{}.json", provider.as_str());
        let journal = Snapshot::load(&self.project, Path::new(&relative), MAX_JOURNAL_BYTES)?;
        let record = read_record(&journal, &self.project, &config.path, provider)?;
        let before = config.bytes.as_deref();
        let current_hash = before.map(hash);
        let unchanged_since_install = record
            .as_ref()
            .is_some_and(|record| Some(&record.installed_hash) == current_hash.as_ref());
        if provider == Provider::OpenCode
            && before.is_some()
            && (action == HookAction::Install || record.is_some())
            && !unchanged_since_install
        {
            return Err(HookError::new(
                Some(&config.path),
                "The OpenCode plugin is occupied by a different or edited file",
            ));
        }

        let (encoding, source) = if let Some(original) = before {
            decode(original, &config.path)?
        } else {
            (Encoding::Utf8(false), "{}\n".to_owned())
        };
        if provider == Provider::OpenCode
            && unchanged_since_install
            && !source.starts_with(PLUGIN_MARKER)
        {
            return Err(HookError::new(
                Some(&config.path),
                "The OpenCode plugin lacks the WindowDock ownership marker",
            ));
        }
        let edit = |install| {
            edit_config(&source, &self.target, provider, install)
                .map_err(|error| HookError::new(Some(&config.path), error))
        };
        let mut writes = Vec::new();
        let (after, next_record) = match action {
            HookAction::Install => {
                let updated = if provider == Provider::OpenCode {
                    self.target.plugin()
                } else {
                    edit(true)?
                };
                let after = encoding.encode(&updated);
                if before == Some(after.as_slice()) && unchanged_since_install {
                    return Ok(Plan {
                        preview: HookPreview {
                            provider,
                            path: config.path,
                            contents: Some(updated),
                            changed: false,
                        },
                        writes,
                    });
                }
                let mut next_record =
                    if let Some(record) = record.filter(|_| unchanged_since_install) {
                        record
                    } else {
                        let baseline = if before.is_some() && provider != Provider::OpenCode {
                            Some(encoding.encode(&edit(false)?))
                        } else {
                            before.map(<[u8]>::to_vec)
                        };
                        let backup_path = if let Some(baseline) = &baseline {
                            let relative = format!(
                                ".windowdock/backups/{}-{}.bak",
                                provider.as_str(),
                                Uuid::new_v4().simple()
                            );
                            let backup = Snapshot::load(
                                &self.project,
                                Path::new(&relative),
                                MAX_SETTINGS_BYTES,
                            )?;
                            if backup.bytes.is_some() {
                                return Err(HookError::new(
                                    Some(&backup.path),
                                    "The integration backup name is occupied",
                                ));
                            }
                            let path = backup.path.clone();
                            writes.push(Mutation {
                                before: backup,
                                after: Some(baseline.clone()),
                            });
                            Some(path)
                        } else {
                            None
                        };
                        Record {
                            provider,
                            project: self.project.clone(),
                            config_path: config.path.clone(),
                            backup_path,
                            original_hash: hash(baseline.as_deref().unwrap_or_default()),
                            installed_hash: String::new(),
                            executable: String::new(),
                            existed: before.is_some(),
                            version: JOURNAL_VERSION,
                        }
                    };
                next_record.installed_hash = hash(&after);
                next_record.executable = self.target.executable().to_owned();
                let journal_bytes = serde_json::to_vec(&next_record)
                    .map_err(|error| HookError::new(Some(&journal.path), error.to_string()))?;
                (Some(after), Some(journal_bytes))
            }
            HookAction::Remove => {
                let after = if let Some(record) = record.filter(|_| unchanged_since_install) {
                    self.restore_backup(&record)?
                } else if before.is_some() && provider != Provider::OpenCode {
                    Some(encoding.encode(&edit(false)?))
                } else {
                    before.map(<[u8]>::to_vec)
                };
                (after, None)
            }
        };
        let changed = before != after.as_deref();
        let contents = after
            .as_deref()
            .map(|bytes| decode(bytes, &config.path).map(|(_, text)| text))
            .transpose()?;
        let preview = HookPreview {
            provider,
            path: config.path.clone(),
            contents,
            changed,
        };
        if changed {
            writes.push(Mutation {
                before: config,
                after,
            });
        }
        if journal.bytes != next_record {
            writes.push(Mutation {
                before: journal,
                after: next_record,
            });
        }
        Ok(Plan { preview, writes })
    }

    fn restore_backup(&self, record: &Record) -> Result<Option<Vec<u8>>, HookError> {
        if !record.existed {
            if record.backup_path.is_some() || record.original_hash != hash(&[]) {
                return Err(HookError::new(
                    Some(&record.config_path),
                    "The integration journal contains inconsistent backup information",
                ));
            }
            return Ok(None);
        }
        let Some(path) = &record.backup_path else {
            return Err(HookError::new(
                Some(&record.config_path),
                "The integration backup path is missing",
            ));
        };
        let Some(name) = path.file_name() else {
            return Err(HookError::new(
                Some(path),
                "The integration backup path is outside the project backup directory",
            ));
        };
        let relative = Path::new(".windowdock/backups").join(name);
        let expected = disk::project_file(&self.project, &relative)?;
        if !disk::same_path(&expected, path) {
            return Err(HookError::new(
                Some(path),
                "The integration backup path is outside the project backup directory",
            ));
        }
        let backup = Snapshot::load(&self.project, &relative, MAX_SETTINGS_BYTES)?;
        if let Some(bytes) = backup.bytes
            && hash(&bytes) == record.original_hash
        {
            Ok(Some(bytes))
        } else {
            Err(HookError::new(
                Some(path),
                "The integration backup is missing or has changed",
            ))
        }
    }

    fn private_state(&self) -> Result<Option<Mutation>, HookError> {
        let file = Snapshot::load(
            &self.project,
            Path::new(".windowdock/.gitignore"),
            MAX_SETTINGS_BYTES,
        )?;
        let (encoding, mut source) = if let Some(bytes) = &file.bytes {
            decode(bytes, &file.path)?
        } else {
            (Encoding::Utf8(false), String::new())
        };
        let marker = "# WindowDock private state";
        let additions: Vec<_> = [marker, "backups/", "integrations/"]
            .into_iter()
            .filter(|entry| !source.lines().any(|line| line.trim_end() == *entry))
            .collect();
        if additions.is_empty() {
            return Ok(None);
        }
        let newline = if source.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        if !source.is_empty() && !source.ends_with('\n') {
            source.push_str(newline);
        }
        for line in additions {
            source.push_str(line);
            source.push_str(newline);
        }
        let after = Some(encoding.encode(&source));
        Ok(Some(Mutation {
            before: file,
            after,
        }))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Record {
    provider: Provider,
    project: PathBuf,
    config_path: PathBuf,
    backup_path: Option<PathBuf>,
    original_hash: String,
    installed_hash: String,
    executable: String,
    existed: bool,
    version: u32,
}

struct Plan {
    preview: HookPreview,
    writes: Vec<Mutation>,
}

struct Mutation {
    before: Snapshot,
    after: Option<Vec<u8>>,
}

fn read_record(
    file: &Snapshot,
    project: &Path,
    config: &Path,
    provider: Provider,
) -> Result<Option<Record>, HookError> {
    let Some(bytes) = &file.bytes else {
        return Ok(None);
    };
    let (_, journal) = decode(bytes, &file.path)?;
    let record: Record = serde_json::from_str(&journal).map_err(|error| {
        HookError::new(
            Some(&file.path),
            format!("Invalid integration journal ({error})"),
        )
    })?;
    if record.version != JOURNAL_VERSION
        || record.provider != provider
        || !disk::same_path(&record.project, project)
        || !disk::same_path(&record.config_path, config)
        || !digest_format(&record.original_hash)
        || !digest_format(&record.installed_hash)
    {
        return Err(HookError::new(
            Some(&file.path),
            "The integration journal differs from this project and provider",
        ));
    }
    Ok(Some(record))
}

pub(crate) fn decode(bytes: &[u8], path: &Path) -> Result<(Encoding, String), HookError> {
    Encoding::read(bytes).map_err(|error| HookError::new(Some(path), error))
}

fn hash(bytes: &[u8]) -> String {
    let mut result = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        let _ = write!(result, "{byte:02X}");
    }
    result
}

fn digest_format(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'A'..=b'F').contains(&byte))
}

fn apply_transaction(project: &Path, writes: &[Mutation]) -> Result<(), HookError> {
    for change in writes {
        if !change
            .before
            .still_matches(project, change.before.bytes.as_deref())?
        {
            return Err(HookError::new(
                Some(&change.before.path),
                "The settings changed during preparation",
            ));
        }
    }
    for (index, change) in writes.iter().enumerate() {
        if let Err(mut failure) = change.before.replace(
            project,
            change.before.bytes.as_deref(),
            change.after.as_deref(),
        ) {
            for completed in writes[..index].iter().rev() {
                if let Err(error) = completed.before.replace(
                    project,
                    completed.after.as_deref(),
                    completed.before.bytes.as_deref(),
                ) {
                    let _ = write!(
                        failure.description,
                        "\nCould not restore a prior integration file ({error})"
                    );
                }
            }
            return Err(failure);
        }
    }
    Ok(())
}
