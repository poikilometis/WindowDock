use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::ops::{BitOr, BitOrAssign};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::model::{GROUPS_VERSION, SETTINGS_VERSION};
use crate::store::{
    GROUPS_FILE, MAX_DOCUMENT_BYTES, SAVE_JOURNAL, SETTINGS_FILE, commit_profile_documents,
    disk_error, invalid_document, load_document, load_document_or_else, plain_path,
    read_bounded_document, stage_document,
};
use crate::{MAX_CAPACITY, Profile, ProfileError, ProfileStore, Settings, UNASSIGNED_SLOT};

pub(crate) const REQUEST_FILE: &str = "profile-reset.json";
const REQUEST_VERSION: i32 = 1;
const MAX_REQUEST_BYTES: u64 = 16 * 1024 * 1024;
const SUPPRESSION_LIMIT: usize = 1000;

/// Flags in the queued reset format shared with WindowDock 0.3.0.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ResetOptions(u16);

impl ResetOptions {
    pub const NONE: Self = Self(0);
    pub const LAYOUT: Self = Self(1 << 0);
    pub const STARTUP: Self = Self(1 << 1);
    pub const PENDING_WINDOWS: Self = Self(1 << 2);
    pub const SAVED_WINDOWS: Self = Self(1 << 3);
    pub const PROJECTS: Self = Self(1 << 4);
    pub const RULES: Self = Self(1 << 5);
    pub const APPEARANCE: Self = Self(1 << 6);
    pub const PREFERENCES: Self = Self(1 << 7);
    pub const AGENT_DATA: Self = Self(1 << 8);
    pub const TERMINAL_HISTORY: Self = Self(1 << 9);
    pub const SNAPSHOTS: Self = Self(1 << 10);
    pub const DIAGNOSTICS: Self = Self(1 << 11);
    pub const ALL: Self = Self((1 << 12) - 1);

    const CONFIG_MASK: Self = Self((1 << 9) - 1);
    const GROUP_MASK: Self = Self(
        Self::LAYOUT.0
            | Self::PENDING_WINDOWS.0
            | Self::SAVED_WINDOWS.0
            | Self::PROJECTS.0
            | Self::APPEARANCE.0
            | Self::AGENT_DATA.0
            | Self::TERMINAL_HISTORY.0,
    );

    pub const fn contains(self, option: Self) -> bool {
        self.0 & option.0 == option.0
    }

    pub const fn from_bits(bits: u16) -> Option<Self> {
        if bits & !Self::ALL.0 == 0 {
            Some(Self(bits))
        } else {
            None
        }
    }

    pub const fn bits(self) -> u16 {
        self.0
    }

    fn check(self, path: &Path) -> Result<(), ProfileError> {
        if self == Self::NONE || Self::from_bits(self.0).is_none() {
            return Err(invalid_document(path, "Invalid profile reset selection."));
        }
        Ok(())
    }
}

impl BitOr for ResetOptions {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for ResetOptions {
    fn bitor_assign(&mut self, rhs: Self) {
        *self = *self | rhs;
    }
}

impl Profile {
    pub fn reset_selection(&mut self, options: ResetOptions, pending: &HashSet<String>) {
        if options == ResetOptions::NONE {
            return;
        }
        if options == ResetOptions::ALL {
            *self = Self::default();
            return;
        }
        let defaults = Settings::default();
        let forget_all = options.contains(ResetOptions::SAVED_WINDOWS);
        if forget_all || options.contains(ResetOptions::PENDING_WINDOWS) {
            self.forget_windows(forget_all, pending);
        }
        if options.contains(ResetOptions::LAYOUT) {
            self.clear_layout(&defaults);
        }
        if options.contains(ResetOptions::STARTUP) {
            self.settings.reopen_terminal = false;
            set_flag(&mut self.settings.projects, "RestoreOnStartup", false);
            set_flag(
                &mut self.settings.recovery_shortcuts,
                "ReopenOnStartup",
                false,
            );
        }
        if options.contains(ResetOptions::PROJECTS) {
            self.settings.projects.clear();
            self.settings.recovery_shortcuts.clear();
            for panel in &mut self.groups.panels {
                panel.project_id = Some(String::new());
                panel.command_id = Some(String::new());
                panel.recovery_shortcut_id = None;
            }
        }
        if options.contains(ResetOptions::RULES) {
            self.settings.rules.clear();
            self.settings.automatic_rules = defaults.automatic_rules;
            self.settings.magnet = defaults.magnet;
        }
        if options.contains(ResetOptions::APPEARANCE) {
            self.clear_appearance(&defaults);
        }
        if options.contains(ResetOptions::PREFERENCES) {
            self.clear_preferences(&defaults);
        }
        if options.contains(ResetOptions::AGENT_DATA) {
            self.clear_agent_data();
        }
        if options.contains(ResetOptions::TERMINAL_HISTORY) {
            for panel in &mut self.groups.panels {
                panel.keep_terminal_history = false;
            }
        }
    }

    fn forget_windows(&mut self, all: bool, pending: &HashSet<String>) {
        let mut removed = HashSet::new();
        self.groups.panels.retain(|panel| {
            if !all && !pending.contains(&panel.id) {
                return true;
            }
            removed.insert(panel.id.clone());
            if panel.handle != 0 && panel.process_id != 0 && panel.process_start_ticks > 0 {
                self.groups.suppressed.push(format!(
                    "{}:{}:{}",
                    panel.process_id, panel.process_start_ticks, panel.handle
                ));
            }
            false
        });
        if removed.is_empty() && !all {
            return;
        }
        let mut seen = HashSet::new();
        self.groups
            .suppressed
            .retain(|identity| seen.insert(identity.clone()));
        let oldest = self
            .groups
            .suppressed
            .len()
            .saturating_sub(SUPPRESSION_LIMIT);
        self.groups.suppressed.drain(..oldest);
        let forget = |reference: &str| all || removed.contains(reference);
        for tab in &mut self.settings.workspaces {
            for reference in [
                &mut tab.active_panel_id,
                &mut tab.pinned_panel_id,
                &mut tab.stack_panel_id,
            ] {
                if all || reference.as_deref().is_some_and(forget) {
                    *reference = None;
                }
            }
            if all {
                tab.layout_slot_count = 0;
            }
            if let Some(tree) = &mut tab.custom_layout {
                forget_tree(tree, &forget);
            }
        }
        for profile in &mut self.settings.display_layout_profiles {
            if let Some(tabs) = profile.get_mut("Tabs").and_then(Value::as_array_mut) {
                for tab in tabs.iter_mut().filter_map(Value::as_object_mut) {
                    for field in ["PinnedPanelId", "StackPanelId"] {
                        forget_field(tab, field, &forget);
                    }
                    if all {
                        tab.insert("SlotCount".into(), Value::from(0));
                    }
                    if let Some(slots) = tab.get_mut("PanelSlots") {
                        if let Some(entries) = slots.as_array_mut() {
                            entries.retain(|entry| {
                                !all && !entry
                                    .get("Key")
                                    .and_then(Value::as_str)
                                    .is_some_and(forget)
                            });
                        } else if let Some(entries) = slots.as_object_mut() {
                            entries.retain(|key, _| !forget(key));
                        }
                    }
                    if let Some(tree) = tab.get_mut("CustomLayout") {
                        forget_tree(tree, &forget);
                    }
                }
            }
        }
    }

    fn clear_layout(&mut self, defaults: &Settings) {
        self.settings.window_x = defaults.window_x;
        self.settings.window_y = defaults.window_y;
        self.settings.window_width = defaults.window_width;
        self.settings.window_height = defaults.window_height;
        self.settings.maximized = defaults.maximized;
        self.settings.display_placements.clear();
        self.settings.display_layout_profiles.clear();
        self.settings.active_display_layout = None;

        let mut tab_windows = HashMap::<_, Vec<_>>::new();
        for panel in &mut self.groups.panels {
            tab_windows
                .entry(panel.workspace_id.clone())
                .or_default()
                .push(panel);
        }
        let default_tab = defaults.current();
        for tab in &mut self.settings.workspaces {
            tab.layout.clone_from(&default_tab.layout);
            tab.columns = default_tab.columns;
            tab.master_ratio = default_tab.master_ratio;
            tab.primary_ratio = default_tab.primary_ratio;
            tab.dual_ratio = default_tab.dual_ratio;
            tab.column_weights.clear();
            tab.row_weights.clear();
            tab.custom_layout = None;
            tab.presentation_display = None;
            tab.virtual_desktop = None;
            tab.active_panel_id = None;
            tab.pinned_panel_id = None;
            tab.stack_panel_id = None;
            let mut panels = tab_windows.remove(&tab.id).unwrap_or_default();
            panels.sort_by_key(|panel| panel.order);
            tab.layout_slot_count = panels.len().min(MAX_CAPACITY);
            for (slot, panel) in panels.into_iter().enumerate() {
                panel.order = if slot < MAX_CAPACITY {
                    slot
                } else {
                    UNASSIGNED_SLOT
                };
                panel.activated_utc = 0;
            }
        }
    }

    fn clear_appearance(&mut self, defaults: &Settings) {
        self.settings.theme_id.clone_from(&defaults.theme_id);
        self.settings.window_style = None;
        self.settings.header_style = None;
        self.settings.tab_style = None;
        let default_tab = defaults.current();
        for tab in &mut self.settings.workspaces {
            tab.background_mode.clone_from(&default_tab.background_mode);
            tab.background_color = default_tab.background_color;
            tab.background_path.clear();
            tab.tab_style = None;
        }
        for panel in &mut self.groups.panels {
            panel.style = None;
        }
    }

    fn clear_preferences(&mut self, defaults: &Settings) {
        self.settings.hover_scroll = defaults.hover_scroll;
        self.settings.min_width = defaults.min_width;
        self.settings.min_height = defaults.min_height;
        self.settings.shortcuts = None;
        self.settings.sleep_mode = None;
        self.settings.agent_notifications = defaults.agent_notifications;
        self.settings.notify_on_completion = defaults.notify_on_completion;
        self.settings.restore_groups = defaults.restore_groups;
        self.settings.workspace_mcp_enabled = false;
        self.settings.ollama_model = None;
    }

    fn clear_agent_data(&mut self) {
        self.settings.last_hook_project = None;
        self.settings.remember_agent_sessions = false;
        self.settings.track_claude_cloud = false;
        self.settings.cloud_copilot_repositories = None;
        for project in &mut self.settings.projects {
            if let Some(commands) = project.get_mut("Commands").and_then(Value::as_array_mut) {
                for command in commands.iter_mut().filter_map(Value::as_object_mut) {
                    command.remove("ResumeSessionKey");
                }
            }
        }
        for panel in &mut self.groups.panels {
            panel.agent_id = Some(String::new());
            panel.hook_sessions.clear();
            panel.agent_sessions.clear();
            panel.terminal_targets.clear();
        }
    }
}

fn set_flag(entries: &mut [Value], name: &str, value: bool) {
    for fields in entries.iter_mut().filter_map(Value::as_object_mut) {
        fields.insert(name.into(), Value::from(value));
    }
}

fn forget_tree(tree: &mut Value, forget: &impl Fn(&str) -> bool) {
    if let Some(branch) = tree.as_object_mut() {
        forget_field(branch, "PanelId", forget);
        for child in ["First", "Second"] {
            if let Some(child) = branch.get_mut(child) {
                forget_tree(child, forget);
            }
        }
    }
}

fn forget_field(fields: &mut Map<String, Value>, field: &str, forget: &impl Fn(&str) -> bool) {
    if fields
        .get(field)
        .and_then(Value::as_str)
        .is_some_and(forget)
    {
        fields.remove(field);
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ResetRequest {
    version: i32,
    options: ResetOptions,
    pending_ids: Vec<String>,
}

impl ProfileStore {
    /// Queue the exact selection before closing. The running profile stays unchanged.
    pub fn queue_reset(
        &self,
        options: ResetOptions,
        pending: &HashSet<String>,
    ) -> Result<(), ProfileError> {
        let path = self.path().join(REQUEST_FILE);
        options.check(&path)?;
        let _lock = self.lock_writer()?;
        let mut pending_ids = if options.contains(ResetOptions::PENDING_WINDOWS)
            && !options.contains(ResetOptions::SAVED_WINDOWS)
        {
            pending
                .iter()
                .filter(|id| !id.is_empty())
                .cloned()
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        pending_ids.sort_unstable();
        let request = ResetRequest {
            version: REQUEST_VERSION,
            options,
            pending_ids,
        };
        stage_document(&path, &request, MAX_REQUEST_BYTES)?.commit()
    }

    /// Cancel before exiting if the normal close was refused. This removes only the request.
    pub fn cancel_reset(&self) -> Result<bool, ProfileError> {
        let path = self.path().join(REQUEST_FILE);
        if !plain_path(&path, false)? {
            return Ok(false);
        }
        let _lock = self.lock_writer()?;
        remove_if_present(&path)
    }

    /// Apply a queued reset before a session loads the profile.
    pub fn apply_pending_reset(&self) -> Result<ResetOptions, ProfileError> {
        let input = self.path().join(REQUEST_FILE);
        if !plain_path(&input, false)? {
            return Ok(ResetOptions::NONE);
        }
        let _lock = self.lock_writer()?;
        // A user-selected profile directory itself can be relocated via a junction.
        // Pin it once, then require regular descendants of the selected root.
        let profile =
            fs::canonicalize(self.path()).map_err(|error| disk_error(self.path(), error))?;
        let request_path = profile.join(REQUEST_FILE);
        if !plain_path(&request_path, false)? {
            return Ok(ResetOptions::NONE);
        }
        let Some((request, _)) = read_bounded_document::<ResetRequest>(
            &request_path,
            REQUEST_VERSION,
            MAX_REQUEST_BYTES,
        )?
        else {
            return Ok(ResetOptions::NONE);
        };
        if request.version != REQUEST_VERSION {
            return Err(invalid_document(
                &request_path,
                "Invalid profile reset request version.",
            ));
        }
        let options = request.options;
        options.check(&request_path)?;
        let all = options == ResetOptions::ALL;
        if !all {
            self.finish_pending_save()?;
        }
        let config_path = profile.join(SETTINGS_FILE);
        let groups_path = profile.join(GROUPS_FILE);
        let config_changed = options.0 & ResetOptions::CONFIG_MASK.0 != 0;
        let groups_changed = options.0 & ResetOptions::GROUP_MASK.0 != 0;
        let cleanup = cleanup_paths(&profile, options, config_changed, groups_changed)?;
        for path in &cleanup {
            plain_path(path, false)?;
        }

        if config_changed || groups_changed {
            let mut state = Profile {
                settings: self.default_settings(),
                groups: Default::default(),
            };
            if config_changed {
                plain_path(&config_path, false)?;
                if !all {
                    state.settings = load_document_or_else(&config_path, SETTINGS_VERSION, || {
                        self.default_settings()
                    })?
                    .0;
                    state.settings.normalize(self.default_workspace_name());
                }
            }
            if groups_changed {
                plain_path(&groups_path, false)?;
                if !all {
                    state.groups = load_document(&groups_path, GROUPS_VERSION)?.0;
                }
            }
            if !all {
                state.reset_selection(options, &request.pending_ids.into_iter().collect());
            }

            let config = config_changed
                .then(|| stage_document(&config_path, &state.settings, MAX_DOCUMENT_BYTES))
                .transpose()?;
            let groups = groups_changed
                .then(|| stage_document(&groups_path, &state.groups, MAX_DOCUMENT_BYTES))
                .transpose()?;
            commit_profile_documents(&profile, config, groups)?;
        }

        for path in cleanup {
            if path.parent().is_some_and(|parent| parent != profile) {
                plain_path(path.parent().expect("checked cleanup parent"), true)?;
            }
            plain_path(&path, false)?;
            remove_if_present(&path)?;
        }
        remove_if_present(&request_path)?;
        Ok(options)
    }
}

fn cleanup_paths(
    profile: &Path,
    options: ResetOptions,
    config_changed: bool,
    groups_changed: bool,
) -> Result<Vec<PathBuf>, ProfileError> {
    let diagnostics = options.contains(ResetOptions::DIAGNOSTICS);
    let agent_data = options.contains(ResetOptions::AGENT_DATA);
    let full = options == ResetOptions::ALL;
    let mut cleanup = managed_entries(profile, |name| {
        managed_sibling(name, REQUEST_FILE, false)
            || (full && managed_sibling(name, SAVE_JOURNAL, true))
            || (config_changed && managed_sibling(name, SETTINGS_FILE, false))
            || (groups_changed && managed_sibling(name, GROUPS_FILE, false))
            || ((config_changed || diagnostics) && invalid_copy(name, SETTINGS_FILE))
            || ((groups_changed || diagnostics) && invalid_copy(name, GROUPS_FILE))
            || (agent_data && managed_sibling(name, "agent-inbox.json", true))
            || (full && managed_sibling(name, "update-notes.json", true))
            || (diagnostics
                && [
                    "WindowDock.log",
                    "WindowDock.previous.log",
                    "update-failed.txt",
                ]
                .iter()
                .any(|file| name == *file || cfg!(windows) && name.eq_ignore_ascii_case(file)))
    })?;
    for (enabled, directory, extension) in [
        (
            options.contains(ResetOptions::TERMINAL_HISTORY),
            "terminal-history",
            ".txt",
        ),
        (
            options.contains(ResetOptions::SNAPSHOTS),
            "workspace-snapshots",
            ".json",
        ),
        (agent_data, "agent-outbox", ".json"),
    ] {
        let directory = profile.join(directory);
        if enabled && plain_path(&directory, true)? {
            cleanup.extend(managed_entries(&directory, |name| {
                name.get(..32).is_some_and(is_simple_uuid)
                    && managed_sibling(name, &format!("{}{extension}", &name[..32]), true)
            })?);
        }
    }
    Ok(cleanup)
}

fn managed_entries(
    directory: &Path,
    managed: impl Fn(&str) -> bool,
) -> Result<Vec<PathBuf>, ProfileError> {
    let mut paths = Vec::new();
    for entry in fs::read_dir(directory).map_err(|error| disk_error(directory, error))? {
        let entry = entry.map_err(|error| disk_error(directory, error))?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if cfg!(windows) {
            if managed(&name.to_ascii_lowercase()) {
                paths.push(entry.path());
            }
        } else if managed(name) {
            paths.push(entry.path());
        }
    }
    Ok(paths)
}

fn managed_sibling(name: &str, file: &str, main: bool) -> bool {
    (main && name == file)
        || name == format!("{file}.bak")
        || name
            .strip_prefix(&format!("{file}.tmp-"))
            .is_some_and(is_simple_uuid)
}

fn invalid_copy(name: &str, file: &str) -> bool {
    name.strip_prefix(&format!("{file}.invalid-"))
        .is_some_and(|suffix| is_simple_uuid(suffix) || legacy_timestamp(suffix))
}

fn legacy_timestamp(suffix: &str) -> bool {
    if suffix.len() != 15
        || suffix.as_bytes()[8] != b'-'
        || !suffix
            .bytes()
            .enumerate()
            .all(|(index, byte)| index == 8 || byte.is_ascii_digit())
    {
        return false;
    }
    let number = |start, end| suffix[start..end].parse::<u32>().unwrap_or_default();
    let year = number(0, 4);
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let days = match number(4, 6) {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    year > 0
        && (1..=days).contains(&number(6, 8))
        && number(9, 11) < 24
        && number(11, 13) < 60
        && number(13, 15) < 60
}

pub(crate) fn is_simple_uuid(value: &str) -> bool {
    value.len() == 32 && Uuid::try_parse(value).is_ok()
}

fn remove_if_present(path: &Path) -> Result<bool, ProfileError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(disk_error(path, error)),
    }
}
