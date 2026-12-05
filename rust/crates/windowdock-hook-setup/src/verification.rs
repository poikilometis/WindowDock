use std::path::Path;

use crate::{
    HookError, Provider,
    commands::{COMMAND_PREFIX, Target},
    disk::{MAX_SETTINGS_BYTES, Snapshot},
    installer::decode,
    jsonc::{Object, parse},
    provider_config_path,
};

pub(crate) fn configured_callback(
    project: &Path,
    target: &Target,
    provider: Provider,
) -> Result<Option<String>, HookError> {
    let snapshot = Snapshot::load(
        project,
        Path::new(provider_config_path(provider)),
        MAX_SETTINGS_BYTES,
    )?;
    let Some(bytes) = snapshot.bytes else {
        return Ok(None);
    };
    let (_, text) = decode(&bytes, &snapshot.path)?;
    let event = provider.events()[0];
    let current = target.command(provider, event);
    let callback = |command: &str| {
        if cfg!(windows) {
            command.strip_prefix(COMMAND_PREFIX).map(str::to_owned)
        } else {
            Some(command.to_owned())
        }
    };

    if provider == Provider::OpenCode {
        // The plugin calls this same CLI bridge. Running the real OpenCode
        // subscription is independently checked by the live-event mode.
        return Ok((text == target.plugin())
            .then(|| callback(&current))
            .flatten());
    }

    let root =
        parse(&text).map_err(|error| HookError::new(Some(&snapshot.path), error.to_string()))?;
    let Some(events) = root
        .object()
        .and_then(|object| object.get("hooks")?.object()?.get(event)?.array())
    else {
        return Ok(None);
    };
    let configured = |expected: &str| {
        events.items.iter().any(|entry| {
            let Some(group) = entry.value.object() else {
                return false;
            };
            if provider == Provider::Copilot {
                return matches_command(group, provider, expected);
            }
            group
                .get("hooks")
                .and_then(|node| node.array())
                .is_some_and(|handlers| {
                    handlers.items.iter().any(|item| {
                        item.value
                            .object()
                            .is_some_and(|handler| matches_command(handler, provider, expected))
                    })
                })
        })
    };
    if configured(&current) {
        return Ok(callback(&current));
    }
    if cfg!(windows) {
        for legacy in [false, true] {
            let released = target.released_command(provider, event, legacy);
            if configured(&released) {
                return Ok(callback(&released));
            }
        }
    }
    Ok(None)
}

fn matches_command(handler: &Object, provider: Provider, expected: &str) -> bool {
    if handler.string("type") != Some("command") {
        return false;
    }
    let field = match provider {
        Provider::Copilot if cfg!(windows) => handler.get("powershell"),
        Provider::Copilot => handler.get("bash"),
        Provider::Codex if cfg!(windows) => handler
            .get("commandWindows")
            .or_else(|| handler.get("command_windows"))
            .or_else(|| handler.get("command")),
        _ => handler.get("command"),
    };
    field.and_then(|node| node.string()) == Some(expected)
}
