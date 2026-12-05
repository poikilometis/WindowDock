use serde_json::json;

use crate::Provider;
use crate::commands::{Target, is_generated_group_key, owns_command};
use crate::jsonc::{self, Array, Edits, Kind, Node, Object};

pub(crate) fn edit_config(
    source: &str,
    target: &Target,
    provider: Provider,
    install: bool,
) -> Result<String, String> {
    let node = jsonc::parse(source).map_err(|error| error.to_string())?;
    let root = node
        .object()
        .ok_or("The settings root must be a JSON object")?;
    let newline = if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let flat = provider == Provider::Copilot;
    let mut edits = Edits::default();
    let mut root_additions = Vec::new();
    if install && flat {
        match root.get("version") {
            None => root_additions.push("\"version\": 1".to_owned()),
            Some(version) if matches!(version.kind, Kind::Number) && version.raw(source) == "1" => {
            }
            _ => return Err("GitHub Copilot CLI hooks require configuration version 1".into()),
        }
    }

    match root.get("hooks") {
        Some(hooks) => {
            let Some(hooks) = hooks.object() else {
                if install || flat {
                    return Err("The hooks setting must be an object".into());
                }
                return Ok(source.to_owned());
            };
            for property in &hooks.properties {
                let requested = install && provider.events().contains(&property.key.as_str());
                if let Some(array) = property.value.array() {
                    let generated = requested.then(|| target.event(provider, &property.key));
                    let mut event = EventEdits {
                        changes: &mut edits,
                        source,
                        newline,
                        provider,
                        generated,
                    };
                    event.apply(array);
                } else if requested {
                    return Err(format!(
                        "The {} hook setting must be an array",
                        property.key
                    ));
                }
            }
            if install {
                let additions = provider
                    .events()
                    .iter()
                    .filter(|name| hooks.get(name).is_none())
                    .map(|&name| format!("{}: [{}]", json!(name), target.event(provider, name)))
                    .collect::<Vec<_>>();
                append_properties(&mut edits, hooks, &additions, newline, "    ", "  ");
            }
        }
        None if install => {
            let properties: Vec<_> = provider
                .events()
                .iter()
                .map(|&name| format!("    {}: [{}]", json!(name), target.event(provider, name)))
                .collect();
            let separator = format!(",{newline}");
            root_additions.push(format!(
                "\"hooks\": {{{newline}{}{newline}  }}",
                properties.join(&separator)
            ));
        }
        None => {}
    }
    append_properties(&mut edits, root, &root_additions, newline, "  ", "");
    edits.apply(source).map_err(|error| error.to_string())
}

fn append_properties(
    edits: &mut Edits,
    object: &Object,
    additions: &[String],
    newline: &str,
    indent: &str,
    closing_indent: &str,
) {
    if additions.is_empty() {
        return;
    }
    let separator = format!(",{newline}{indent}");
    let comma = if object
        .properties
        .last()
        .is_some_and(|property| property.comma.is_none())
    {
        ","
    } else {
        ""
    };
    edits.insert(
        object.close,
        format!(
            "{comma}{newline}{indent}{}{newline}{closing_indent}",
            additions.join(&separator)
        ),
    );
}

enum Change {
    Keep,
    Remove,
    Replace(String),
}

struct EventEdits<'a> {
    changes: &'a mut Edits,
    source: &'a str,
    newline: &'a str,
    provider: Provider,
    generated: Option<String>,
}

impl EventEdits<'_> {
    fn apply(&mut self, array: &Array) {
        let last = array.items.len().saturating_sub(1);
        let changes: Vec<_> = array
            .items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let removable = if self.provider == Provider::Copilot {
                    owns_flat_handler(&item.value, self.provider)
                } else {
                    self.edit_group(&item.value)
                };
                if !removable {
                    return Change::Keep;
                }
                if index == last
                    && let Some(generated) = self.generated.take()
                {
                    if item.value.raw(self.source) == generated {
                        Change::Keep
                    } else {
                        Change::Replace(generated)
                    }
                } else {
                    Change::Remove
                }
            })
            .collect();
        update_items(
            self.changes,
            array,
            changes,
            self.generated.take(),
            self.newline,
            "      ",
            "    ",
        );
    }

    fn edit_group(&mut self, node: &Node) -> bool {
        let Some(group) = node.object() else {
            return false;
        };
        let Some(handlers) = group.get("hooks").and_then(Node::array) else {
            return false;
        };
        let changes: Vec<_> = handlers
            .items
            .iter()
            .map(|item| {
                if owns_handler(&item.value, self.provider) {
                    Change::Remove
                } else {
                    Change::Keep
                }
            })
            .collect();
        if changes.is_empty()
            || !changes
                .iter()
                .any(|change| matches!(change, Change::Remove))
        {
            return false;
        }
        let matcher = group.string("matcher");
        if changes
            .iter()
            .all(|change| matches!(change, Change::Remove))
            && group
                .properties
                .iter()
                .all(|property| is_generated_group_key(&property.key, matcher))
        {
            return true;
        }
        update_items(self.changes, handlers, changes, None, self.newline, "", "");
        false
    }
}

fn update_items(
    edits: &mut Edits,
    array: &Array,
    changes: Vec<Change>,
    addition: Option<String>,
    newline: &str,
    indent: &str,
    closing_indent: &str,
) {
    let mut retained = changes
        .iter()
        .filter(|change| !matches!(change, Change::Remove))
        .count();
    let trailing_comma = array.items.last().is_some_and(|item| item.comma.is_some());
    let mut needs_comma = false;
    for (item, change) in array.items.iter().zip(changes) {
        let keep = !matches!(change, Change::Remove);
        if keep {
            retained -= 1;
            needs_comma = item.comma.is_none();
        }
        if let Some(comma) = item.comma
            && (!keep || retained == 0 && addition.is_none() && !trailing_comma)
        {
            edits.remove(comma..comma + 1);
        }
        match change {
            Change::Keep => {}
            Change::Remove => edits.remove(item.value.span.clone()),
            Change::Replace(text) => edits.replace(item.value.span.clone(), text),
        }
    }
    if let Some(addition) = addition {
        let comma = if needs_comma { "," } else { "" };
        edits.insert(
            array.close,
            format!("{comma}{newline}{indent}{addition}{newline}{closing_indent}"),
        );
    }
}

fn owns_handler(node: &Node, provider: Provider) -> bool {
    let Some(handler) = node
        .object()
        .filter(|object| object.string("type") == Some("command"))
    else {
        return false;
    };
    if ["bash", "powershell", "exec"]
        .iter()
        .any(|key| handler.get(key).is_some())
    {
        return false;
    }
    let mut commands = ["command", "commandWindows", "command_windows"]
        .iter()
        .filter_map(|key| handler.get(key))
        .peekable();
    commands.peek().is_some()
        && commands.all(|command| {
            command
                .string()
                .is_some_and(|command| owns_command(command, provider))
        })
}

fn owns_flat_handler(node: &Node, provider: Provider) -> bool {
    let Some(handler) = node.object() else {
        return false;
    };
    if ["command", "exec", "commandWindows", "command_windows"]
        .iter()
        .any(|key| handler.get(key).is_some())
    {
        return false;
    }
    let mut commands = ["bash", "powershell"]
        .iter()
        .filter_map(|key| handler.get(key))
        .peekable();
    commands.peek().is_some()
        && commands.all(|command| {
            command
                .string()
                .is_some_and(|command| owns_command(command, provider))
        })
}
