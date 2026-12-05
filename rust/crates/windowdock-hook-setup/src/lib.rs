//! Project-scoped setup for WindowDock's existing agent hook protocol.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

mod commands;
mod disk;
mod editor;
mod installer;
mod jsonc;
mod verification;

pub use installer::HookSetup;
pub use windowdock_agent::Provider;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookAction {
    Install,
    Remove,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookPreview {
    pub provider: Provider,
    pub path: PathBuf,
    pub contents: Option<String>,
    pub changed: bool,
}

#[derive(Debug)]
pub struct HookError {
    description: String,
    path: Option<PathBuf>,
    source: Option<io::Error>,
}

impl HookError {
    fn new(path: Option<&Path>, description: impl Into<String>) -> Self {
        Self {
            description: description.into(),
            path: path.map(Path::to_owned),
            source: None,
        }
    }

    fn io(path: &Path, description: impl Into<String>, source: io::Error) -> Self {
        Self {
            description: description.into(),
            path: Some(path.to_owned()),
            source: Some(source),
        }
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }
}

impl fmt::Display for HookError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.description)?;
        if let Some(path) = &self.path {
            write!(formatter, " ({})", path.display())?;
        }
        if let Some(source) = &self.source {
            write!(formatter, " [{source}]")?;
        }
        Ok(())
    }
}

impl std::error::Error for HookError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source
            .as_ref()
            .map(|error| error as &(dyn std::error::Error + 'static))
    }
}

/// Config location inside a project for each supported provider.
pub const fn provider_config_path(provider: Provider) -> &'static str {
    match provider {
        Provider::Claude => ".claude/settings.local.json",
        Provider::Codex => ".codex/hooks.json",
        Provider::Gemini => ".gemini/settings.json",
        Provider::Copilot => ".github/hooks/windowdock.json",
        Provider::Qwen => ".qwen/settings.json",
        Provider::OpenCode => ".opencode/plugins/windowdock/index.ts",
    }
}
