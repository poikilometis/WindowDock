use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use windowdock_agent::Provider;
use windowdock_profile::{Profile, new_id};

type Extra = BTreeMap<String, Value>;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct ProjectProfile {
    #[serde(deserialize_with = "null_default")]
    pub id: String,
    #[serde(deserialize_with = "null_default")]
    pub name: String,
    #[serde(deserialize_with = "null_default")]
    pub workspace_id: String,
    #[serde(deserialize_with = "nullable_items")]
    pub commands: Vec<ProjectCommand>,
    #[serde(skip_serializing_if = "is_false")]
    pub restore_on_startup: bool,
    #[serde(flatten)]
    pub extra: Extra,
}

impl ProjectProfile {
    pub fn new(workspace_id: impl Into<String>) -> Self {
        Self {
            id: new_id(),
            name: "New project".into(),
            workspace_id: workspace_id.into(),
            ..Self::default()
        }
    }

    fn normalize(&mut self) {
        if self.id.is_empty() {
            self.id = new_id();
        }
        if self.name.trim().is_empty() {
            self.name = "Project".into();
        }
        // Keep older launcher entries intact. The UI can cap the number of new commands.
        for command in &mut self.commands {
            command.normalize();
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct ProjectCommand {
    #[serde(deserialize_with = "null_default")]
    pub id: String,
    #[serde(deserialize_with = "null_default")]
    pub name: String,
    #[serde(deserialize_with = "null_default")]
    pub executable: String,
    #[serde(deserialize_with = "null_default")]
    pub arguments: String,
    #[serde(deserialize_with = "null_default")]
    pub directory: String,
    #[serde(deserialize_with = "null_default")]
    pub title_pattern: String,
    #[serde(deserialize_with = "null_default")]
    pub integration_id: String,
    #[serde(
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    pub reuse_process: String,
    #[serde(
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    pub reuse_title: String,
    #[serde(
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    pub resume_arguments: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resume_session_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_issue_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_base_commit: Option<String>,
    #[serde(deserialize_with = "nullable_items")]
    pub environment: Vec<EnvironmentEntry>,
    #[serde(flatten)]
    pub extra: Extra,
}

impl ProjectCommand {
    pub fn new() -> Self {
        let windows = cfg!(windows);
        #[cfg(windows)]
        let (executable, arguments) = ("powershell.exe".into(), "-NoExit".into());
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let (executable, arguments) = crate::posix::default_terminal();
        #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
        let (executable, arguments) = (String::new(), String::new());
        Self {
            id: new_id(),
            name: "Terminal".into(),
            executable,
            arguments,
            directory: std::env::var(if windows { "USERPROFILE" } else { "HOME" })
                .unwrap_or_default(),
            ..Self::default()
        }
    }

    pub(crate) fn normalize(&mut self) {
        if self.id.is_empty() {
            self.id = new_id();
        }
        self.name = self.name.trim().to_owned();
        if self.name.is_empty() {
            self.name = "Terminal".into();
        }
        self.executable = self.executable.trim().into();
        self.reuse_process = self.reuse_process.trim().into();
        self.reuse_title = self.reuse_title.trim().into();
        if self
            .resume_session_key
            .as_ref()
            .is_some_and(|key| key.len() > 128)
        {
            self.resume_session_key = None;
        }
        if !self.task_base_commit.as_deref().is_some_and(is_commit_id) {
            self.task_base_commit = None;
        }
        self.environment.retain(EnvironmentEntry::valid);
    }

    pub fn direct_provider(&self) -> Option<Provider> {
        direct_provider(Path::new(&self.executable))
    }

    pub fn hook_provider(&self) -> Option<Provider> {
        if self.integration_id == "auto" {
            self.direct_provider().or_else(|| {
                let mut matching = Provider::ALL.into_iter().filter(|provider| {
                    self.arguments
                        .split(|c: char| !c.is_ascii_alphanumeric())
                        .any(|token| provider.as_str().eq_ignore_ascii_case(token))
                });
                let provider = matching.next()?;
                matching.next().is_none().then_some(provider)
            })
        } else {
            Provider::parse(&self.integration_id)
        }
    }
}

pub(crate) fn direct_provider(executable: &Path) -> Option<Provider> {
    let program = executable.file_stem()?.to_str()?;
    Provider::ALL
        .into_iter()
        .find(|provider| provider.as_str().eq_ignore_ascii_case(program))
}

pub(crate) fn is_commit_id(value: &str) -> bool {
    (value.len() == 40 || value.len() == 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct EnvironmentEntry {
    #[serde(deserialize_with = "null_default")]
    pub key: String,
    #[serde(deserialize_with = "null_default")]
    pub value: String,
    #[serde(flatten)]
    pub extra: Extra,
}

impl EnvironmentEntry {
    pub fn valid(&self) -> bool {
        !self.key.trim().is_empty() && !self.key.contains(['=', '\0']) && !self.value.contains('\0')
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct RecoveryShortcut {
    #[serde(deserialize_with = "null_default")]
    pub id: String,
    #[serde(deserialize_with = "null_default")]
    pub process_name: String,
    #[serde(deserialize_with = "null_default")]
    pub class_name: String,
    pub executable_path: Option<String>,
    #[serde(deserialize_with = "null_default")]
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub launch_title: Option<String>,
    #[serde(skip_serializing_if = "is_false")]
    pub reopen_on_startup: bool,
    #[serde(flatten)]
    pub extra: Extra,
}

impl RecoveryShortcut {
    pub fn valid(&self) -> bool {
        !self.id.trim().is_empty()
            && !self.process_name.trim().is_empty()
            && !self.class_name.trim().is_empty()
            && is_shortcut_path(Path::new(&self.path))
    }
}

pub(crate) fn is_shortcut_path(path: &Path) -> bool {
    path.is_absolute()
        && path.as_os_str().to_string_lossy().encode_utf16().count() <= 4096
        && path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("lnk"))
}

pub(crate) fn validate_shortcut(path: &Path) -> io::Result<()> {
    if !is_shortcut_path(path) || !path.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "The original Windows shortcut is unavailable.",
        ));
    }
    Ok(())
}

pub fn read_projects(profile: &Profile) -> serde_json::Result<Vec<ProjectProfile>> {
    let mut projects: Vec<ProjectProfile> = read_values(&profile.settings.projects)?;
    for project in &mut projects {
        project.normalize();
    }
    Ok(projects)
}

pub fn write_projects(
    profile: &mut Profile,
    projects: &[ProjectProfile],
) -> serde_json::Result<()> {
    profile.settings.projects = projects
        .iter()
        .map(serde_json::to_value)
        .collect::<Result<_, _>>()?;
    Ok(())
}

pub fn read_shortcuts(profile: &Profile) -> serde_json::Result<Vec<RecoveryShortcut>> {
    read_values(&profile.settings.recovery_shortcuts)
}

pub fn write_shortcuts(
    profile: &mut Profile,
    shortcuts: &[RecoveryShortcut],
) -> serde_json::Result<()> {
    profile.settings.recovery_shortcuts = shortcuts
        .iter()
        .map(serde_json::to_value)
        .collect::<Result<_, _>>()?;
    Ok(())
}

fn read_values<T: serde::de::DeserializeOwned>(values: &[Value]) -> serde_json::Result<Vec<T>> {
    values
        .iter()
        .filter(|value| !value.is_null())
        .cloned()
        .map(serde_json::from_value)
        .collect()
}

fn null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

fn nullable_items<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Option::<Vec<Option<T>>>::deserialize(deserializer)?
        .unwrap_or_default()
        .into_iter()
        .flatten()
        .collect())
}

fn is_false(value: &bool) -> bool {
    !value
}
