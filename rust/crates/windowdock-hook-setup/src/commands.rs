use std::path::Path;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use windowdock_agent::{HOOK_MANIFEST, HOOK_PROTOCOL};

use crate::{HookError, Provider};

const COMMAND_PREFIX: &str = "powershell.exe -NoLogo -NoProfile -NonInteractive -EncodedCommand ";
const COMMAND_MARKER: &str = "# WindowDock managed hook v1";
pub(crate) const PLUGIN_MARKER: &str = "// WindowDock managed OpenCode v2 bridge";
const CLAUDE_PERMISSION_MATCHER: &str = "permission_prompt|elicitation_dialog";

pub(crate) struct Target {
    executable: String,
    manifest: String,
    profile: String,
}

impl Target {
    pub fn new(executable: &Path, profile: &Path) -> Result<Self, HookError> {
        let parent = executable
            .parent()
            .ok_or_else(|| HookError::new(Some(executable), "Select a WindowDock executable"))?;
        let manifest = parent.join(HOOK_MANIFEST);
        Ok(Self {
            executable: path_text(executable)?,
            manifest: path_text(&manifest)?,
            profile: path_text(profile)?,
        })
    }

    pub fn executable(&self) -> &str {
        &self.executable
    }

    pub fn event(&self, provider: Provider, name: &str) -> String {
        let command = self.command(provider, name);
        if provider == Provider::Copilot {
            return json!({"type":"command","powershell":command,"timeoutSec":5}).to_string();
        }
        let short = matches!(name, "SessionEnd" | "Interrupt");
        let timeout = if provider == Provider::Gemini {
            5000
        } else if short {
            3
        } else {
            5
        };
        let mut handler = json!({"type":"command","command":command,"timeout":timeout});
        if provider == Provider::Codex {
            handler["commandWindows"] = Value::String(command);
        }
        if provider == Provider::Gemini {
            handler["name"] = Value::String(format!("windowdock-{}", name.to_ascii_lowercase()));
        } else if !short {
            handler["async"] = Value::Bool(true);
        }
        let mut group = json!({"hooks":[handler]});
        if provider == Provider::Claude && name == "Notification" {
            group["matcher"] = Value::String(CLAUDE_PERMISSION_MATCHER.to_owned());
        }
        group.to_string()
    }

    fn command(&self, provider: Provider, name: &str) -> String {
        let script = self.script(provider, name);
        let bytes: Vec<_> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
        format!("{COMMAND_PREFIX}{}", STANDARD.encode(bytes))
    }

    pub fn script(&self, provider: Provider, name: &str) -> String {
        render(
            include_str!("adapter.ps1"),
            &[
                ("marker", COMMAND_MARKER),
                ("provider", provider.as_str()),
                ("event", name),
                ("protocol", &HOOK_PROTOCOL.to_string()),
                ("executable", &powershell_string(&self.executable)),
                ("manifest", &powershell_string(&self.manifest)),
                ("profile", &powershell_string(&self.profile)),
            ],
        )
    }

    pub fn plugin(&self) -> String {
        render(
            include_str!("opencode.ts"),
            &[
                ("executable", &json!(&self.executable).to_string()),
                ("manifest", &json!(&self.manifest).to_string()),
                ("profile", &json!(&self.profile).to_string()),
                ("events", &json!(Provider::OpenCode.events()).to_string()),
                ("protocol", &HOOK_PROTOCOL.to_string()),
            ],
        )
    }
}

fn path_text(path: &Path) -> Result<String, HookError> {
    path.to_str()
        .filter(|value| !value.chars().any(char::is_control))
        .map(str::to_owned)
        .ok_or_else(|| {
            HookError::new(
                Some(path),
                "The integration path must contain valid Unicode text",
            )
        })
}

fn powershell_string(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

fn render(template: &str, values: &[(&str, &str)]) -> String {
    let mut result = String::new();
    for (index, piece) in template.split("@@").enumerate() {
        if index % 2 == 0 {
            result.push_str(piece);
        } else if let Some((_, value)) = values.iter().find(|(key, _)| *key == piece) {
            result.push_str(value);
        }
    }
    result
}

pub(crate) fn owns_command(command: &str, provider: Provider) -> bool {
    let Some(prefix) = command.get(..COMMAND_PREFIX.len()) else {
        return false;
    };
    if !prefix.eq_ignore_ascii_case(COMMAND_PREFIX) {
        return false;
    }
    let Ok(bytes) = STANDARD.decode(&command[COMMAND_PREFIX.len()..]) else {
        return false;
    };
    let (pairs, extra) = bytes.as_chunks::<2>();
    if !extra.is_empty() {
        return false;
    }
    let marker = format!("{COMMAND_MARKER}; provider={}; event=", provider.as_str());
    pairs
        .iter()
        .map(|&pair| u16::from_le_bytes(pair))
        .take(marker.len())
        .eq(marker.encode_utf16())
}

pub(crate) fn is_generated_group_key(key: &str, matcher: Option<&str>) -> bool {
    key == "hooks" || key == "matcher" && matcher == Some(CLAUDE_PERMISSION_MATCHER)
}
