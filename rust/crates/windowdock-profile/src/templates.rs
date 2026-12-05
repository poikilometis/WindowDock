use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use windowdock_layout::SplitArea;

use crate::snapshots::{is_exclusion, rule_tab};
use crate::store::{invalid_document, read_bounded_document, stage_document};
use crate::{Profile, ProfileError, Workspace, new_id};

const FORMAT: &str = "WindowDock.WorkspaceTemplate";
const VERSION: i32 = 1;
const MAX_BYTES: u64 = 16 * 1024 * 1024;
const RULE_FIELDS: &[&str] = &[
    "Id",
    "Name",
    "ProcessPattern",
    "TitlePattern",
    "WorkspaceId",
    "ExecutablePattern",
    "DirectoryPattern",
    "Enabled",
    "Exclude",
    "TerminalOnly",
    "Overflow",
    "Link",
];

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct WorkspaceTemplate {
    format: String,
    version: i32,
    tabs: Vec<Workspace>,
    rules: Vec<Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TemplateBindingKind {
    Directory,
    Executable,
    Image,
    Display,
}

impl TemplateBindingKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Directory => "Directory",
            Self::Executable => "Executable",
            Self::Image => "Image",
            Self::Display => "Display",
        }
    }

    fn is_reference(self, reference: &str) -> bool {
        if reference.is_empty() {
            return true;
        }
        reference
            .strip_prefix(self.label())
            .and_then(|value| value.strip_prefix('-'))
            .and_then(|value| value.parse::<i32>().ok())
            .is_some_and(|number| number > 0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TemplateBinding {
    pub kind: TemplateBindingKind,
    pub id: String,
    pub used_by: Vec<String>,
}

#[derive(Debug)]
pub struct MappedTemplate {
    pub tabs: Vec<Workspace>,
    pub rules: Vec<Value>,
    pub skipped_rules: usize,
}

impl WorkspaceTemplate {
    pub fn capture(profile: &Profile) -> Result<Self, ProfileError> {
        use TemplateBindingKind::{Directory, Display, Executable, Image};

        let label = Path::new("workspace template");
        let ids = profile
            .settings
            .workspaces
            .iter()
            .enumerate()
            .map(|(index, tab)| (tab.id.as_str(), format!("tab-{}", index + 1)))
            .collect::<HashMap<_, _>>();
        if ids.is_empty() || ids.len() != profile.settings.workspaces.len() {
            return Err(invalid_document(
                label,
                "The profile workspace IDs are invalid.",
            ));
        }
        let mut bindings = HashMap::new();
        let mut attach = |kind: TemplateBindingKind, value: &str| {
            if value.trim().is_empty() {
                return None;
            }
            let number = bindings.len() + 1;
            Some(
                bindings
                    .entry((kind, value.to_owned()))
                    .or_insert_with(|| format!("{}-{number}", kind.label()))
                    .clone(),
            )
        };
        let mut tabs = profile.settings.workspaces.clone();
        for tab in &mut tabs {
            tab.id.clone_from(&ids[tab.id.as_str()]);
            tab.overflow_for = tab
                .overflow_for
                .as_deref()
                .and_then(|id| ids.get(id))
                .cloned();
            tab.presentation_display = tab
                .presentation_display
                .as_deref()
                .and_then(|display| attach(Display, display));
            tab.background_path = if tab.background_mode == "image" {
                attach(Image, &tab.background_path).unwrap_or_default()
            } else {
                String::new()
            };
            sanitize_tab(tab);
        }
        let mut rules = Vec::new();
        for source in profile
            .settings
            .rules
            .iter()
            .filter(|rule| valid_rule_types(rule))
        {
            let workspace = rule_tab(source).and_then(|id| ids.get(id)).cloned();
            if !is_exclusion(source) && workspace.is_none() {
                continue;
            }
            let mut rule = public_rule(source);
            rule.insert(
                "Id".into(),
                Value::from(format!("rule-{}", rules.len() + 1)),
            );
            rule.insert("WorkspaceId".into(), Value::from(workspace));
            for (field, kind) in [
                ("DirectoryPattern", Directory),
                ("ExecutablePattern", Executable),
            ] {
                let reference = string(source, field).and_then(|value| attach(kind, value));
                set_optional(&mut rule, field, reference);
            }
            rules.push(Value::Object(rule));
        }
        let template = Self {
            format: FORMAT.into(),
            version: VERSION,
            tabs,
            rules,
        };
        template.validate(label)?;
        Ok(template)
    }

    pub fn read(path: &Path) -> Result<Self, ProfileError> {
        let Some((template, _)) = read_bounded_document::<Self>(path, VERSION, MAX_BYTES)? else {
            return Err(invalid_document(path, "Workspace template does not exist."));
        };
        template.validate(path)?;
        Ok(template)
    }

    pub fn save(&self, path: &Path) -> Result<(), ProfileError> {
        self.validate(path)?;
        // Even a template imported from an unknown source should export only known fields.
        let mut public = self.clone();
        for tab in &mut public.tabs {
            sanitize_tab(tab);
        }
        for rule in &mut public.rules {
            *rule = Value::Object(public_rule(rule));
        }
        stage_document(path, &public, MAX_BYTES)?.commit()
    }

    pub fn tabs(&self) -> &[Workspace] {
        &self.tabs
    }

    pub fn bindings(&self) -> Vec<TemplateBinding> {
        use TemplateBindingKind::{Directory, Display, Executable, Image};

        let mut result = Vec::<TemplateBinding>::new();
        let mut add = |kind, id: &str, user: &str| {
            if id.is_empty() {
                return;
            }
            if let Some(binding) = result
                .iter_mut()
                .find(|binding| binding.kind == kind && binding.id == id)
            {
                if !binding.used_by.iter().any(|label| label == user) {
                    binding.used_by.push(user.into());
                }
            } else {
                result.push(TemplateBinding {
                    kind,
                    id: id.into(),
                    used_by: vec![user.into()],
                });
            }
        };
        for tab in &self.tabs {
            add(
                Display,
                tab.presentation_display.as_deref().unwrap_or_default(),
                &tab.name,
            );
            add(Image, &tab.background_path, &tab.name);
        }
        for rule in &self.rules {
            let name = string(rule, "Name").unwrap_or("Rule");
            add(
                Directory,
                string(rule, "DirectoryPattern").unwrap_or_default(),
                name,
            );
            add(
                Executable,
                string(rule, "ExecutablePattern").unwrap_or_default(),
                name,
            );
        }
        result
    }

    pub fn map(
        &self,
        mappings: &HashMap<String, String>,
        displays: &HashSet<String>,
        enable_rules: bool,
    ) -> Result<MappedTemplate, ProfileError> {
        self.validate(Path::new("workspace template"))?;
        let ids = self
            .tabs
            .iter()
            .map(|tab| (tab.id.as_str(), new_id()))
            .collect::<HashMap<_, _>>();
        let mapped = |reference: &str| {
            mappings
                .get(reference)
                .map(|value| value.trim())
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        let mut tabs = self.tabs.clone();
        for tab in &mut tabs {
            tab.id.clone_from(&ids[tab.id.as_str()]);
            tab.overflow_for = tab
                .overflow_for
                .as_deref()
                .and_then(|id| ids.get(id))
                .cloned();
            tab.presentation_display = tab
                .presentation_display
                .as_deref()
                .and_then(mapped)
                .filter(|display| displays.contains(display));
            tab.background_path = mapped(&tab.background_path).unwrap_or_default();
            if tab.background_mode == "image" && tab.background_path.is_empty() {
                tab.background_mode = "solid".into();
            }
            sanitize_tab(tab);
            tab.normalize();
        }
        let mut rules = Vec::new();
        for source in &self.rules {
            let mut rule = public_rule(source);
            let references = ["DirectoryPattern", "ExecutablePattern"]
                .into_iter()
                .filter_map(|field| {
                    string(source, field)
                        .filter(|value| !value.is_empty())
                        .map(|value| (field, value))
                });
            let Some(paths) = references
                .map(|(field, reference)| {
                    let path = mapped(reference)?;
                    // A truncated path may capture a broader set of windows.
                    (path.encode_utf16().count() <= 2048).then_some((field, path))
                })
                .collect::<Option<Vec<_>>>()
            else {
                continue;
            };
            for (field, path) in paths {
                rule.insert(field.into(), Value::from(path));
            }
            let workspace_id = rule_tab(source)
                .and_then(|id| ids.get(id))
                .unwrap_or(&tabs[0].id);
            rule.insert("Id".into(), Value::from(new_id()));
            rule.insert("WorkspaceId".into(), Value::from(workspace_id.clone()));
            let enabled = enable_rules
                && source
                    .get("Enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or_default();
            rule.insert("Enabled".into(), Value::from(enabled));
            rules.push(Value::Object(rule));
        }
        let skipped_rules = self.rules.len() - rules.len();
        Ok(MappedTemplate {
            tabs,
            rules,
            skipped_rules,
        })
    }

    fn validate(&self, path: &Path) -> Result<(), ProfileError> {
        use TemplateBindingKind::{Directory, Display, Executable, Image};

        let mut ids = HashSet::new();
        let valid_tabs = self.tabs.iter().all(|tab| {
            !tab.id.trim().is_empty()
                && ids.insert(tab.id.as_str())
                && Display.is_reference(tab.presentation_display.as_deref().unwrap_or_default())
                && Image.is_reference(&tab.background_path)
                && (tab.custom_layout.is_none() || tab.split_area().is_some())
        });
        if self.format != FORMAT
            || self.version != VERSION
            || self.tabs.is_empty()
            || !valid_tabs
            || !self.rules.iter().all(|rule| {
                valid_rule_types(rule)
                    && (is_exclusion(rule) || rule_tab(rule).is_some_and(|id| ids.contains(id)))
                    && Directory.is_reference(string(rule, "DirectoryPattern").unwrap_or_default())
                    && Executable
                        .is_reference(string(rule, "ExecutablePattern").unwrap_or_default())
            })
        {
            return Err(invalid_document(path, "Invalid workspace template."));
        }
        Ok(())
    }
}

impl Profile {
    pub fn apply_template(&mut self, mapped: MappedTemplate) -> bool {
        let Some(tab) = mapped.tabs.first() else {
            return false;
        };
        let selected = tab.id.clone();
        self.settings.workspaces.extend(mapped.tabs);
        self.settings.rules.extend(mapped.rules);
        self.settings.select_workspace(&selected)
    }
}

fn sanitize_tab(tab: &mut Workspace) {
    tab.virtual_desktop = None;
    tab.active_panel_id = None;
    tab.pinned_panel_id = None;
    tab.stack_panel_id = None;
    tab.extra.clear();
    if let Some(style) = &mut tab.tab_style {
        style.extra.clear();
    }
    let clean = tab.split_area().map(|mut area| {
        clear_panel_ids(&mut area);
        area
    });
    tab.custom_layout = clean.and_then(|area| serde_json::to_value(area).ok());
}

fn clear_panel_ids(area: &mut SplitArea) {
    area.panel_id = None;
    for child in [&mut area.first, &mut area.second].into_iter().flatten() {
        clear_panel_ids(child);
    }
}

fn valid_rule_types(rule: &Value) -> bool {
    rule.as_object().is_some_and(|fields| {
        RULE_FIELDS.iter().all(|field| {
            fields.get(*field).is_none_or(|value| {
                if ["Enabled", "Exclude", "TerminalOnly", "Overflow", "Link"].contains(field) {
                    value.is_boolean()
                } else {
                    value.is_string() || value.is_null()
                }
            })
        })
    })
}

fn string<'a>(value: &'a Value, field: &str) -> Option<&'a str> {
    value.get(field).and_then(Value::as_str)
}

fn public_rule(source: &Value) -> Map<String, Value> {
    RULE_FIELDS
        .iter()
        .filter_map(|field| {
            source
                .get(*field)
                .cloned()
                .map(|value| (field.to_string(), value))
        })
        .collect()
}

fn set_optional(fields: &mut Map<String, Value>, field: &str, value: Option<String>) {
    if let Some(value) = value {
        fields.insert(field.into(), Value::from(value));
    } else {
        fields.remove(field);
    }
}
