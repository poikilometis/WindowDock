use std::path::{Path, PathBuf};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use windowdock_agent::{HOOK_MANIFEST, HOOK_PROTOCOL};

use crate::{HookError, Provider};

pub(crate) const COMMAND_PREFIX: &str =
    "powershell.exe -NoLogo -NoProfile -NonInteractive -EncodedCommand ";
const POSIX_COMMAND_PREFIX: &str = "/bin/sh -c ";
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
        let manifest = hook_manifest(parent);
        Ok(Self {
            executable: path_text(executable)?,
            manifest: path_text(&manifest)?,
            profile: path_text(profile)?,
        })
    }

    pub fn executable(&self) -> &str {
        &self.executable
    }

    pub fn profile(&self) -> &str {
        &self.profile
    }

    pub fn event(&self, provider: Provider, name: &str) -> String {
        let command = self.command(provider, name);
        if provider == Provider::Copilot {
            let shell = if cfg!(windows) { "powershell" } else { "bash" };
            return json!({"type":"command",(shell):command,"timeoutSec":5}).to_string();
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
        if cfg!(windows) && provider == Provider::Codex {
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

    pub fn command(&self, provider: Provider, name: &str) -> String {
        let script = self.script(provider, name);
        if cfg!(windows) {
            encoded_command(&script)
        } else {
            format!("{POSIX_COMMAND_PREFIX}{}", posix_string(&script))
        }
    }

    pub fn released_command(&self, provider: Provider, name: &str, legacy: bool) -> String {
        const READER: &str = "$reader=[IO.StreamReader]::new([Console]::OpenStandardInput(),[Text.UTF8Encoding]::new($false),$true); ";
        let payload = if legacy {
            format!("{READER}$payload=$reader.ReadToEnd(); $reader.Dispose()\n")
        } else {
            format!(
                "{READER}$buffer=[char[]]::new(4096); $payload=[Text.StringBuilder]::new()\n\
                 try {{ while(($n=$reader.Read($buffer,0,$buffer.Length)) -gt 0){{ if($payload.Length+$n -gt {}) {{ [Console]::Out.Write('{{}}');exit 0 }}; [void]$payload.Append($buffer,0,$n) }} }} finally {{ $reader.Dispose() }}\n",
                2 * 1024 * 1024,
            )
        };
        let profile = if legacy {
            String::new()
        } else {
            format!(
                "if([string]::IsNullOrWhiteSpace($env:WINDOWDOCK_DATA_DIR)){{$p.StartInfo.EnvironmentVariables['WINDOWDOCK_DATA_DIR']={}}}\n",
                powershell_string(&self.profile)
            )
        };
        let script = render(
            &include_str!("released_adapter.ps1").replace("\r\n", "\n"),
            &[
                ("marker", COMMAND_MARKER),
                ("provider", provider.as_str()),
                ("event", name),
                ("protocol", &HOOK_PROTOCOL.to_string()),
                ("executable", &powershell_string(&self.executable)),
                ("manifest", &powershell_string(&self.manifest)),
                ("readPayload", &payload),
                ("profile", &profile),
                (
                    "payload",
                    if legacy {
                        "$payload"
                    } else {
                        "$payload.ToString()"
                    },
                ),
            ],
        );
        encoded_command(&script)
    }

    pub fn script(&self, provider: Provider, name: &str) -> String {
        if !cfg!(windows) {
            return render(
                include_str!("adapter.sh"),
                &[
                    ("marker", COMMAND_MARKER),
                    ("provider", provider.as_str()),
                    ("event", name),
                    ("protocol", &HOOK_PROTOCOL.to_string()),
                    ("executable", &posix_string(&self.executable)),
                    ("manifest", &posix_string(&self.manifest)),
                    ("profile", &posix_string(&self.profile)),
                ],
            );
        }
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

fn hook_manifest(bin: &Path) -> PathBuf {
    #[cfg(target_os = "linux")]
    if bin.file_name().is_some_and(|name| name == "bin")
        && let Some(prefix) = bin.parent()
    {
        let packaged = prefix.join("share/windowdock").join(HOOK_MANIFEST);
        if packaged.is_file() {
            return packaged;
        }
    }
    #[cfg(target_os = "macos")]
    if bin.ends_with("Contents/MacOS")
        && let Some(contents) = bin.parent()
    {
        return contents.join("Resources").join(HOOK_MANIFEST);
    }
    bin.join(HOOK_MANIFEST)
}

pub(crate) fn posix_string(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\"'\"'"))
}

fn encoded_command(script: &str) -> String {
    format!("{COMMAND_PREFIX}{}", encoded_utf16(script))
}

fn encoded_utf16(value: &str) -> String {
    let bytes: Vec<_> = value.encode_utf16().flat_map(u16::to_le_bytes).collect();
    STANDARD.encode(bytes)
}

pub(crate) fn path_text(path: &Path) -> Result<String, HookError> {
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

pub(crate) fn powershell_string(text: &str) -> String {
    // PowerShell also recognizes typographic single quotes as delimiters.
    if text.contains(['\u{2018}', '\u{2019}', '\u{201a}', '\u{201b}']) {
        return format!(
            "([Text.Encoding]::Unicode.GetString([Convert]::FromBase64String('{}')))",
            encoded_utf16(text),
        );
    }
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
    let marker = format!("{COMMAND_MARKER}; provider={}; event=", provider.as_str());
    if let Some(script) = command.strip_prefix(POSIX_COMMAND_PREFIX) {
        return script
            .strip_prefix('\'')
            .is_some_and(|text| text.starts_with(&marker));
    }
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
    pairs
        .iter()
        .map(|&pair| u16::from_le_bytes(pair))
        .take(marker.len())
        .eq(marker.encode_utf16())
}

pub(crate) fn is_generated_group_key(key: &str, matcher: Option<&str>) -> bool {
    key == "hooks" || key == "matcher" && matcher == Some(CLAUDE_PERMISSION_MATCHER)
}
