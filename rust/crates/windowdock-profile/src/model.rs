use std::collections::{BTreeMap, HashSet};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use uuid::Uuid;
use windowdock_layout::SplitArea;

pub(crate) const SETTINGS_VERSION: i32 = 4;
pub(crate) const GROUPS_VERSION: i32 = 1;
pub(crate) const DEFAULT_WORKSPACE_NAME: &str = "Agents";
pub const MAX_CAPACITY: usize = 25;
/// A saved role without a reserved slot, stored by earlier versions as -1.
pub const UNASSIGNED_SLOT: usize = usize::MAX;

pub const DEFAULT_BACKGROUND: i32 = 0xff13_161b_u32 as i32;
const UNIX_EPOCH_TICKS: i64 = 621_355_968_000_000_000;
const RETENTION_TICKS: i64 = 30 * 24 * 60 * 60 * 10_000_000;

type Extra = BTreeMap<String, Value>;

#[derive(Clone, Debug, Default)]
pub struct Profile {
    pub settings: Settings,
    pub groups: Groups,
}

impl Profile {
    /// Saved roles with a known tab and recent identity. Other records remain on disk.
    pub fn restorable_panels(&self, now: i64) -> impl Iterator<Item = &SavedPanel> {
        let cutoff = now.saturating_sub(RETENTION_TICKS);
        let workspaces: HashSet<_> = self.settings.workspaces.iter().map(|tab| &tab.id).collect();
        let mut seen = HashSet::new();
        self.groups.panels.iter().filter(move |panel| {
            !panel.id.is_empty()
                && !panel.process_name.is_empty()
                && workspaces.contains(&panel.workspace_id)
                && panel.last_seen_utc >= cutoff
                && seen.insert(&panel.id)
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default = "Settings::legacy_defaults", rename_all = "PascalCase")]
pub struct Settings {
    pub version: i32,
    pub hover_scroll: bool,
    #[serde(deserialize_with = "null_default")]
    pub theme_id: String,
    pub min_width: i32,
    pub min_height: i32,
    pub window_x: i32,
    pub window_y: i32,
    pub window_width: i32,
    pub window_height: i32,
    pub maximized: bool,
    pub magnet: bool,
    #[serde(deserialize_with = "null_default")]
    pub selected_workspace: String,
    #[serde(deserialize_with = "nullable_items")]
    pub workspaces: Vec<Workspace>,
    pub restore_groups: bool,
    pub automatic_rules: bool,
    #[serde(deserialize_with = "null_default")]
    pub rules: Vec<Value>,
    #[serde(deserialize_with = "null_default")]
    pub projects: Vec<Value>,
    pub last_hook_project: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shortcuts: Option<Value>,
    pub agent_notifications: bool,
    pub notify_on_completion: bool,
    pub remember_agent_sessions: bool,
    pub reopen_terminal: bool,
    #[serde(
        deserialize_with = "null_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub recovery_shortcuts: Vec<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_style: Option<SurfaceStyle>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub header_style: Option<SurfaceStyle>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tab_style: Option<SurfaceStyle>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sleep_mode: Option<String>,
    #[serde(
        deserialize_with = "null_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub display_placements: Vec<Value>,
    pub workspace_mcp_enabled: bool,
    pub track_claude_cloud: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cloud_copilot_repositories: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ollama_model: Option<String>,
    #[serde(
        deserialize_with = "null_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub display_layout_profiles: Vec<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_display_layout: Option<String>,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for Settings {
    fn default() -> Self {
        Self::with_default_workspace(DEFAULT_WORKSPACE_NAME)
    }
}

impl Settings {
    pub(crate) fn with_default_workspace(name: &str) -> Self {
        let tab = Workspace::new(name);
        Self {
            version: SETTINGS_VERSION,
            hover_scroll: true,
            theme_id: "frost".into(),
            min_width: 440,
            min_height: 280,
            window_x: i32::MIN,
            window_y: i32::MIN,
            window_width: 1440,
            window_height: 920,
            selected_workspace: tab.id.clone(),
            workspaces: vec![tab],
            restore_groups: true,
            automatic_rules: true,
            ..Self::legacy_defaults()
        }
    }
    fn legacy_defaults() -> Self {
        Self {
            version: 0,
            hover_scroll: false,
            theme_id: String::new(),
            min_width: 0,
            min_height: 0,
            window_x: 0,
            window_y: 0,
            window_width: 0,
            window_height: 0,
            maximized: false,
            magnet: false,
            selected_workspace: String::new(),
            workspaces: Vec::new(),
            restore_groups: false,
            automatic_rules: false,
            rules: Vec::new(),
            projects: Vec::new(),
            last_hook_project: None,
            shortcuts: None,
            agent_notifications: false,
            notify_on_completion: false,
            remember_agent_sessions: false,
            reopen_terminal: false,
            recovery_shortcuts: Vec::new(),
            window_style: None,
            header_style: None,
            tab_style: None,
            sleep_mode: None,
            display_placements: Vec::new(),
            workspace_mcp_enabled: false,
            track_claude_cloud: false,
            cloud_copilot_repositories: None,
            ollama_model: None,
            display_layout_profiles: Vec::new(),
            active_display_layout: None,
            extra: Extra::new(),
        }
    }

    pub fn workspace(&self, id: &str) -> Option<&Workspace> {
        self.workspaces.iter().find(|tab| tab.id == id)
    }

    pub fn workspace_mut(&mut self, id: &str) -> Option<&mut Workspace> {
        self.workspaces.iter_mut().find(|tab| tab.id == id)
    }

    /// The selected tab, falling back to the first tab if it no longer exists.
    pub fn current(&self) -> &Workspace {
        self.workspace(&self.selected_workspace)
            .unwrap_or_else(|| &self.workspaces[0])
    }

    pub fn new_workspace(&mut self, name: impl Into<String>) -> &mut Workspace {
        self.workspaces.push(Workspace::new(name));
        self.workspaces
            .last_mut()
            .expect("workspace was just added")
    }

    pub fn select_workspace(&mut self, id: &str) -> bool {
        if self.workspace(id).is_none() {
            return false;
        }
        self.selected_workspace = id.to_owned();
        true
    }

    pub(crate) fn normalize(&mut self, default_workspace_name: &str) {
        if self.version < 3 {
            self.hover_scroll = true;
            self.theme_id = "frost".into();
        }
        if self.version < 4 {
            self.restore_groups = true;
            self.automatic_rules = true;
        }
        self.version = SETTINGS_VERSION;
        if !matches!(
            self.theme_id.as_str(),
            "graphite" | "light" | "frost" | "glass" | "beams"
        ) {
            self.theme_id = "frost".into();
        }
        self.min_width = self.min_width.clamp(320, 1200);
        self.min_height = self.min_height.clamp(200, 900);
        self.window_width = self.window_width.max(640);
        self.window_height = self.window_height.max(360);
        if self.workspaces.is_empty() {
            self.workspaces.push(Workspace::new(default_workspace_name));
        }

        let mut ids = HashSet::with_capacity(self.workspaces.len());
        for tab in &mut self.workspaces {
            if tab.id.is_empty() || !ids.insert(tab.id.clone()) {
                // Keep the first tab's ID, as saved roles may still reference it.
                tab.id = new_id();
                ids.insert(tab.id.clone());
            }
            tab.normalize();
        }
        if !ids.contains(&self.selected_workspace) {
            self.selected_workspace.clone_from(&self.workspaces[0].id);
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Workspace {
    #[serde(deserialize_with = "null_default")]
    pub id: String,
    #[serde(deserialize_with = "null_default")]
    pub name: String,
    #[serde(deserialize_with = "nonnegative")]
    pub capacity: usize,
    #[serde(deserialize_with = "nonnegative")]
    pub columns: usize,
    #[serde(deserialize_with = "null_default")]
    pub background_mode: String,
    pub background_color: i32,
    #[serde(deserialize_with = "null_default")]
    pub background_path: String,
    #[serde(deserialize_with = "null_default")]
    pub layout: String,
    pub overflow_for: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_panel_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pinned_panel_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stack_panel_id: Option<String>,
    pub master_ratio: f64,
    pub primary_ratio: f64,
    pub dual_ratio: f64,
    #[serde(deserialize_with = "null_default")]
    pub column_weights: Vec<f64>,
    #[serde(deserialize_with = "null_default")]
    pub row_weights: Vec<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_layout: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub presentation_display: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub virtual_desktop: Option<String>,
    #[serde(deserialize_with = "nonnegative")]
    pub layout_slot_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tab_style: Option<SurfaceStyle>,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Workspace {
    pub fn new(name: impl Into<String>) -> Self {
        let mut tab = Self {
            id: new_id(),
            name: name.into(),
            capacity: 15,
            background_mode: "solid".into(),
            background_color: DEFAULT_BACKGROUND,
            layout: "grid".into(),
            master_ratio: 0.60,
            primary_ratio: 0.58,
            dual_ratio: 0.50,
            ..Self::default()
        };
        tab.normalize();
        tab
    }

    pub fn normalize(&mut self) {
        let name = self.name.trim();
        self.name = if name.is_empty() {
            "Tab".into()
        } else {
            let mut utf16 = 0;
            name.chars()
                .take_while(|character| {
                    utf16 += character.len_utf16();
                    utf16 <= 48
                })
                .collect()
        };
        self.capacity = self.capacity.clamp(1, MAX_CAPACITY);
        self.columns = self.columns.min(6);
        self.layout_slot_count = self.layout_slot_count.min(MAX_CAPACITY);
        if !matches!(
            self.layout.as_str(),
            "grid" | "master" | "dual" | "stack" | "adaptive" | "custom"
        ) {
            self.layout = "grid".into();
        }
        if !matches!(
            self.background_mode.as_str(),
            "solid" | "image" | "transparent"
        ) {
            self.background_mode = "solid".into();
        }
        self.master_ratio = ratio(self.master_ratio, 0.60);
        self.primary_ratio = ratio(self.primary_ratio, 0.58);
        self.dual_ratio = ratio(self.dual_ratio, 0.50);
        validate_weights(&mut self.column_weights);
        validate_weights(&mut self.row_weights);
    }

    pub fn split_area(&self) -> Option<SplitArea> {
        let mut area: SplitArea =
            serde_json::from_value(self.custom_layout.as_ref()?.clone()).ok()?;
        area.normalize().then_some(area)
    }

    pub fn set_split_area(&mut self, area: Option<&SplitArea>) -> serde_json::Result<()> {
        let mut next = area.map(serde_json::to_value).transpose()?;
        if let (Some(previous), Some(next)) = (self.custom_layout.as_ref(), next.as_mut()) {
            preserve_split_extensions(previous, next);
        }
        self.custom_layout = next;
        Ok(())
    }
}

fn preserve_split_extensions(previous: &Value, next: &mut Value) {
    let (Some(previous), Some(next)) = (previous.as_object(), next.as_object_mut()) else {
        return;
    };
    for (name, value) in previous {
        match name.as_str() {
            "First" | "Second" => {
                if let Some(child) = next.get_mut(name) {
                    preserve_split_extensions(value, child);
                }
            }
            "PanelId" | "SideBySide" | "Ratio" => (),
            _ => {
                next.entry(name).or_insert_with(|| value.clone());
            }
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct SurfaceStyle {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fill: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_color: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_color: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opacity: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title_color: Option<u32>,
    #[serde(flatten)]
    pub extra: Extra,
}

impl SurfaceStyle {
    pub fn effective(defaults: Option<&Self>, local: Option<&Self>) -> Self {
        match (defaults, local) {
            (default, None) => default.cloned().unwrap_or_default(),
            (None, Some(local)) => local.clone(),
            (Some(default), Some(local)) => {
                let fill = match local.fill.as_deref() {
                    Some("solid" | "gradient" | "flow" | "theme") => local,
                    _ => default,
                };
                Self {
                    opacity: local.opacity.or(default.opacity),
                    title_color: local.title_color.or(default.title_color),
                    ..fill.clone()
                }
            }
        }
    }

    pub fn opacity_percent(&self, minimum: i32) -> i32 {
        self.opacity
            .unwrap_or(100)
            .clamp(minimum.clamp(0, 100), 100)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Groups {
    pub version: i32,
    #[serde(deserialize_with = "nullable_items")]
    pub panels: Vec<SavedPanel>,
    #[serde(deserialize_with = "nullable_items")]
    pub suppressed: Vec<String>,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for Groups {
    fn default() -> Self {
        Self {
            version: GROUPS_VERSION,
            panels: Vec::new(),
            suppressed: Vec::new(),
            extra: Extra::new(),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct SavedPanel {
    #[serde(deserialize_with = "null_default")]
    pub id: String,
    #[serde(deserialize_with = "null_default")]
    pub workspace_id: String,
    #[serde(deserialize_with = "null_default")]
    pub alias: String,
    #[serde(deserialize_with = "null_default")]
    pub title: String,
    #[serde(deserialize_with = "null_default")]
    pub process_name: String,
    #[serde(deserialize_with = "null_default")]
    pub class_name: String,
    pub agent_id: Option<String>,
    pub handle: i64,
    pub process_start_ticks: i64,
    pub last_seen_utc: i64,
    pub process_id: u32,
    #[serde(
        deserialize_with = "deserialize_order",
        serialize_with = "serialize_order"
    )]
    pub order: usize,
    #[serde(deserialize_with = "nullable_items")]
    pub hook_sessions: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recovery_shortcut_id: Option<String>,
    pub activated_utc: i64,
    pub linked: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub executable_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_directory: Option<String>,
    #[serde(
        deserialize_with = "null_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub agent_sessions: Vec<Value>,
    #[serde(
        deserialize_with = "null_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub terminal_targets: Vec<Value>,
    pub keep_terminal_history: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub style: Option<SurfaceStyle>,
    #[serde(flatten)]
    pub extra: Extra,
}

impl SavedPanel {
    pub fn explicit_shortcut_id(&self) -> Option<&str> {
        self.recovery_shortcut_id
            .as_deref()
            .filter(|id| !id.trim().is_empty())
    }
}

pub fn new_id() -> String {
    Uuid::new_v4().simple().to_string()
}

/// UTC time in the 100-nanosecond units used by the existing .NET profile.
pub fn now_utc_ticks() -> i64 {
    match SystemTime::now().duration_since(SystemTime::UNIX_EPOCH) {
        Ok(duration) => UNIX_EPOCH_TICKS.saturating_add(duration_ticks(duration)),
        Err(error) => UNIX_EPOCH_TICKS.saturating_sub(duration_ticks(error.duration())),
    }
}

fn duration_ticks(duration: Duration) -> i64 {
    i64::try_from(duration.as_nanos() / 100).unwrap_or(i64::MAX)
}

pub(crate) fn null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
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
    let items = Option::<Vec<Option<T>>>::deserialize(deserializer)?.unwrap_or_default();
    Ok(items.into_iter().flatten().collect())
}

fn nonnegative<'de, D: Deserializer<'de>>(deserializer: D) -> Result<usize, D::Error> {
    i64::deserialize(deserializer).map(|value| usize::try_from(value).unwrap_or_default())
}

fn deserialize_order<'de, D: Deserializer<'de>>(deserializer: D) -> Result<usize, D::Error> {
    i32::deserialize(deserializer).map(|index| usize::try_from(index).unwrap_or(UNASSIGNED_SLOT))
}

fn serialize_order<S: Serializer>(index: &usize, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_i32(i32::try_from(*index).unwrap_or(-1))
}

fn ratio(value: f64, fallback: f64) -> f64 {
    if value.is_finite() && value > 0.0 {
        value.clamp(0.15, 0.85)
    } else {
        fallback
    }
}

fn validate_weights(weights: &mut Vec<f64>) {
    if weights.len() > MAX_CAPACITY || weights.iter().any(|w| !w.is_finite() || *w <= 0.0) {
        weights.clear();
    }
}
