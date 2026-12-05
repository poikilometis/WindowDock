use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::reset::{REQUEST_FILE, is_simple_uuid};
use crate::store::{
    MAX_DOCUMENT_BYTES, disk_error, invalid_document, plain_path, read_document, stage_document,
};
use crate::{
    MAX_CAPACITY, Profile, ProfileError, ProfileStore, SavedPanel, Workspace, new_id, now_utc_ticks,
};

const DIRECTORY: &str = "workspace-snapshots";
const VERSION: i32 = 1;
const MAX_DOTNET_TICKS: i64 = 3_155_378_975_999_999_999;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct WorkspaceSnapshot {
    pub version: i32,
    pub id: String,
    pub name: String,
    pub created_utc: i64,
    pub selected_tab: String,
    pub tabs: Vec<Workspace>,
    pub panels: Vec<SavedPanel>,
    pub rules: Vec<Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapshotChange {
    Added,
    Removed,
    Same,
    Modified,
}

#[derive(Debug)]
pub struct SnapshotTabDiff<'a> {
    pub before: Option<&'a Workspace>,
    pub after: Option<&'a Workspace>,
    pub change: SnapshotChange,
    pub current_panels: Vec<&'a SavedPanel>,
    pub saved_panels: Vec<&'a SavedPanel>,
    pub current_rules: Vec<&'a Value>,
    pub saved_rules: Vec<&'a Value>,
}

#[derive(Debug, Default)]
pub struct SnapshotLibrary {
    pub snapshots: Vec<WorkspaceSnapshot>,
    pub warnings: Vec<ProfileError>,
}

/// Workspace metadata to commit after the shell returns the listed windows.
pub struct SnapshotRestore {
    pub profile: Profile,
    pub release_roles: Vec<String>,
}

impl WorkspaceSnapshot {
    pub fn capture(profile: &Profile, name: impl AsRef<str>) -> Self {
        let tabs = profile
            .settings
            .workspaces
            .iter()
            .map(|tab| &tab.id)
            .collect::<HashSet<_>>();
        let mut ids = HashSet::new();
        let panels = profile
            .groups
            .panels
            .iter()
            .filter(|panel| tabs.contains(&panel.workspace_id) && ids.insert(&panel.id))
            .cloned()
            .collect();
        Self {
            version: VERSION,
            id: new_id(),
            name: name.as_ref().trim().into(),
            created_utc: now_utc_ticks(),
            selected_tab: profile.settings.selected_workspace.clone(),
            tabs: profile.settings.workspaces.clone(),
            panels,
            rules: profile.settings.rules.clone(),
            extra: BTreeMap::new(),
        }
    }

    fn validate(&self, id: &str) -> bool {
        if self.version != VERSION
            || self.id != id
            || !is_simple_uuid(id)
            || self.name.trim().is_empty()
            || self.name.encode_utf16().count() > 48
            || !(1..=MAX_DOTNET_TICKS).contains(&self.created_utc)
            || self.tabs.is_empty()
        {
            return false;
        }
        let mut tabs = HashSet::new();
        let mut roles = HashSet::new();
        self.tabs
            .iter()
            .all(|tab| !tab.id.trim().is_empty() && tabs.insert(&tab.id))
            && self.panels.iter().all(|panel| {
                !panel.id.trim().is_empty()
                    && tabs.contains(&panel.workspace_id)
                    && roles.insert(&panel.id)
            })
            && self
                .rules
                .iter()
                .all(|rule| rule_id(rule).is_some_and(|id| !id.is_empty()))
    }

    pub fn compare<'a>(&'a self, profile: &'a Profile) -> Vec<SnapshotTabDiff<'a>> {
        let current = profile
            .settings
            .workspaces
            .iter()
            .map(|tab| (tab.id.as_str(), tab))
            .collect::<HashMap<_, _>>();
        let saved = self
            .tabs
            .iter()
            .map(|tab| tab.id.as_str())
            .collect::<HashSet<_>>();
        let remaining = profile
            .settings
            .workspaces
            .iter()
            .filter(|tab| !saved.contains(tab.id.as_str()));
        self.tabs
            .iter()
            .map(|tab| {
                compare_tab(
                    profile,
                    self,
                    current.get(tab.id.as_str()).copied(),
                    Some(tab),
                )
            })
            .chain(remaining.map(|tab| compare_tab(profile, self, Some(tab), None)))
            .collect()
    }

    pub fn plan_restore(
        &self,
        profile: &Profile,
        tab_id: Option<&str>,
        live_roles: &HashSet<String>,
        displays: &HashSet<String>,
    ) -> Result<SnapshotRestore, ProfileError> {
        let label = Path::new("workspace snapshot");
        if !self.validate(&self.id) {
            return Err(invalid_document(label, "Invalid workspace snapshot."));
        }
        let mut tabs = self
            .tabs
            .iter()
            .filter(|tab| tab_id.is_none_or(|id| tab.id == id))
            .cloned()
            .collect::<Vec<_>>();
        if tabs.is_empty() {
            return Err(invalid_document(
                label,
                "The selected tab is not in this snapshot.",
            ));
        }
        let tab_ids = tabs
            .iter()
            .map(|tab| tab.id.clone())
            .collect::<HashSet<_>>();
        let mut desired = self
            .panels
            .iter()
            .filter(|role| tab_ids.contains(&role.workspace_id))
            .collect::<Vec<_>>();
        desired.sort_by_key(|role| role.order);
        let desired_ids = desired.iter().map(|role| &role.id).collect::<HashSet<_>>();
        let live = profile
            .groups
            .panels
            .iter()
            .filter(|role| live_roles.contains(&role.id))
            .collect::<Vec<_>>();
        let (bindings, used) = bind_live_roles(&desired, &live, &tabs);
        let in_scope = |role: &SavedPanel| tab_id.is_none() || tab_ids.contains(&role.workspace_id);
        let release_roles = live
            .iter()
            .filter(|role| in_scope(role) && !used.contains(role.id.as_str()))
            .map(|role| role.id.clone())
            .collect();

        for tab in &mut tabs {
            if tab
                .presentation_display
                .as_ref()
                .is_some_and(|display| !displays.contains(display))
            {
                tab.presentation_display = None;
            }
            let rebind = |id: &str| bindings.get(id).map(|panel| panel.id.clone());
            for id in [
                &mut tab.active_panel_id,
                &mut tab.pinned_panel_id,
                &mut tab.stack_panel_id,
            ] {
                if let Some(replacement) = id.as_deref().and_then(rebind) {
                    *id = Some(replacement);
                }
            }
            if let Some(tree) = &mut tab.custom_layout {
                rewrite_panel_refs(tree, &rebind);
            }
            tab.normalize();
        }

        let mut result = profile.clone();
        if let Some(id) = tab_id {
            let tab = tabs.pop().expect("restore contains the selected tab");
            if let Some(previous) = result.settings.workspace_mut(id) {
                *previous = tab;
            } else {
                result.settings.workspaces.push(tab);
            }
            restore_tab_rules(&mut result.settings.rules, &self.rules, id);
            result.settings.select_workspace(id);
        } else {
            result.settings.workspaces = tabs;
            result.settings.rules.clone_from(&self.rules);
            if !result.settings.select_workspace(&self.selected_tab) {
                result.settings.selected_workspace = result.settings.workspaces[0].id.clone();
            }
        }
        result.groups.panels.retain(|role| {
            !in_scope(role)
                && !used.contains(role.id.as_str())
                && (live_roles.contains(&role.id) || !desired_ids.contains(&role.id))
        });
        let mut occupied = HashMap::<_, Vec<usize>>::new();
        let remaining_ids = result
            .groups
            .panels
            .iter()
            .map(|role| role.id.clone())
            .collect::<HashSet<_>>();
        let now = now_utc_ticks();
        for saved in desired {
            if let Some(current) = bindings.get(saved.id.as_str()) {
                let mut role = (**current).clone();
                role.workspace_id.clone_from(&saved.workspace_id);
                role.alias.clone_from(&saved.alias);
                role.style.clone_from(&saved.style);
                let slots = occupied.entry(saved.workspace_id.as_str()).or_default();
                let slot = windowdock_layout::choose_layout_slot(slots, &[], Some(saved.order))
                    .expect("live binding respects the tab's capacity");
                slots.push(slot);
                role.order = slot;
                let tab = result
                    .settings
                    .workspace_mut(&saved.workspace_id)
                    .expect("restored tab exists");
                tab.layout_slot_count = tab.layout_slot_count.max(slot + 1);
                result.groups.panels.push(role);
            } else if !remaining_ids.contains(&saved.id) {
                let mut role = saved.clone();
                role.last_seen_utc = now;
                result.groups.panels.push(role);
            }
        }
        for tab in &mut result.settings.workspaces {
            if !tab_ids.contains(&tab.id)
                && !result
                    .groups
                    .panels
                    .iter()
                    .any(|role| role.workspace_id == tab.id)
            {
                tab.layout_slot_count = 0;
            }
        }
        Ok(SnapshotRestore {
            profile: result,
            release_roles,
        })
    }
}

type BoundRoles<'a> = (HashMap<&'a str, &'a SavedPanel>, HashSet<&'a str>);

fn bind_live_roles<'a>(
    desired: &[&'a SavedPanel],
    live: &[&'a SavedPanel],
    tabs: &[Workspace],
) -> BoundRoles<'a> {
    let by_id = live
        .iter()
        .map(|role| (role.id.as_str(), *role))
        .collect::<HashMap<_, _>>();
    let mut matched = HashMap::new();
    let mut used = HashSet::new();
    for role in desired {
        if let Some(&current) = by_id.get(role.id.as_str()) {
            matched.insert(role.id.as_str(), current);
            used.insert(current.id.as_str());
        }
    }

    type Identity = (u32, i64, i64);
    fn identity(role: &SavedPanel) -> Option<Identity> {
        (role.process_id != 0 && role.process_start_ticks > 0 && role.handle != 0).then_some((
            role.process_id,
            role.process_start_ticks,
            role.handle,
        ))
    }
    let mut available = HashMap::new();
    for &current in live {
        if !used.contains(current.id.as_str())
            && let Some(identity) = identity(current)
        {
            available
                .entry(identity)
                .and_modify(|role| *role = None)
                .or_insert(Some(current));
        }
    }
    let mut seen = HashSet::new();
    let mut tied = HashSet::new();
    for role in desired {
        if !matched.contains_key(role.id.as_str())
            && let Some(identity) = identity(role)
            && !seen.insert(identity)
        {
            tied.insert(identity);
        }
    }
    for role in desired {
        if let std::collections::hash_map::Entry::Vacant(entry) = matched.entry(role.id.as_str())
            && let Some(identity) = identity(role)
            && !tied.contains(&identity)
            && let Some(Some(current)) = available.remove(&identity)
        {
            entry.insert(current);
            used.insert(current.id.as_str());
        }
    }
    let capacities = tabs
        .iter()
        .map(|tab| (tab.id.as_str(), tab.capacity.clamp(1, MAX_CAPACITY)))
        .collect::<HashMap<_, _>>();
    let mut counts = HashMap::new();
    for role in desired {
        if let Some(&current) = matched.get(role.id.as_str()) {
            let count = counts.entry(role.workspace_id.as_str()).or_insert(0);
            if *count >= capacities[role.workspace_id.as_str()] {
                matched.remove(role.id.as_str());
                used.remove(current.id.as_str());
            } else {
                *count += 1;
            }
        }
    }
    (matched, used)
}

fn restore_tab_rules(rules: &mut Vec<Value>, snapshot: &[Value], tab_id: &str) {
    let scoped = |rule: &Value| !is_exclusion(rule) && rule_tab(rule) == Some(tab_id);
    let excluded_ids = rules
        .iter()
        .filter(|rule| is_exclusion(rule))
        .filter_map(rule_id)
        .collect::<HashSet<_>>();
    let restore_ids = snapshot
        .iter()
        .filter(|rule| scoped(rule))
        .filter_map(rule_id)
        .filter(|id| !excluded_ids.contains(id))
        .collect::<HashSet<_>>();
    rules.retain(|rule| {
        !scoped(rule)
            && (is_exclusion(rule) || rule_id(rule).is_none_or(|id| !restore_ids.contains(id)))
    });
    let mut anchor = None;
    for rule in snapshot.iter().rev() {
        let Some(id) = rule_id(rule) else { continue };
        if restore_ids.contains(id) {
            let index = anchor
                .and_then(|anchor| rules.iter().position(|old| rule_id(old) == Some(anchor)))
                .unwrap_or(rules.len());
            rules.insert(index, rule.clone());
            anchor = Some(id);
        } else if rules.iter().any(|old| rule_id(old) == Some(id)) {
            anchor = Some(id);
        }
    }
}

fn rewrite_panel_refs(tree: &mut Value, replace: &impl Fn(&str) -> Option<String>) {
    if let Some(node) = tree.as_object_mut() {
        if let Some(id) = node
            .get("PanelId")
            .and_then(Value::as_str)
            .and_then(replace)
        {
            node.insert("PanelId".into(), Value::from(id));
        }
        for branch in ["First", "Second"] {
            if let Some(child) = node.get_mut(branch) {
                rewrite_panel_refs(child, replace);
            }
        }
    }
}

fn compare_tab<'a>(
    profile: &'a Profile,
    snapshot: &'a WorkspaceSnapshot,
    before: Option<&'a Workspace>,
    after: Option<&'a Workspace>,
) -> SnapshotTabDiff<'a> {
    let panel_roles = |panels: &'a [SavedPanel], tab: Option<&Workspace>| {
        let mut roles = panels
            .iter()
            .filter(|role| tab.is_some_and(|tab| tab.id == role.workspace_id))
            .collect::<Vec<_>>();
        roles.sort_by_key(|panel| panel.order);
        roles
    };
    let tab_rules = |rules: &'a [Value], tab: Option<&Workspace>| {
        rules
            .iter()
            .filter(|rule| tab.is_some_and(|tab| rule_tab(rule) == Some(&tab.id)))
            .collect::<Vec<_>>()
    };
    let current_panels = panel_roles(&profile.groups.panels, before);
    let saved_panels = panel_roles(&snapshot.panels, after);
    let current_rules = tab_rules(&profile.settings.rules, before);
    let saved_rules = tab_rules(&snapshot.rules, after);
    let change = match (before, after) {
        (None, _) => SnapshotChange::Added,
        (_, None) => SnapshotChange::Removed,
        (Some(before), Some(after))
            if before == after
                && current_rules == saved_rules
                && current_panels
                    .iter()
                    .map(|role| panel_shape(role))
                    .eq(saved_panels.iter().map(|role| panel_shape(role))) =>
        {
            SnapshotChange::Same
        }
        _ => SnapshotChange::Modified,
    };
    SnapshotTabDiff {
        before,
        after,
        change,
        current_panels,
        saved_panels,
        current_rules,
        saved_rules,
    }
}

fn panel_shape(panel: &SavedPanel) -> (&str, &str, usize, Option<&crate::SurfaceStyle>) {
    let caption = [&panel.alias, &panel.title, &panel.process_name]
        .into_iter()
        .find(|value| !value.trim().is_empty())
        .map_or("", String::as_str);
    (&panel.id, caption, panel.order, panel.style.as_ref())
}

pub(crate) fn rule_tab(rule: &Value) -> Option<&str> {
    rule.get("WorkspaceId").and_then(Value::as_str)
}

pub(crate) fn rule_id(rule: &Value) -> Option<&str> {
    rule.get("Id").and_then(Value::as_str)
}

pub(crate) fn is_exclusion(rule: &Value) -> bool {
    rule.get("Exclude")
        .and_then(Value::as_bool)
        .unwrap_or_default()
}

impl ProfileStore {
    pub fn list_snapshots(&self) -> Result<SnapshotLibrary, ProfileError> {
        let directory = self.path().join(DIRECTORY);
        let mut result = SnapshotLibrary::default();
        if !plain_path(&directory, true)? {
            return Ok(result);
        }
        for entry in fs::read_dir(&directory).map_err(|error| disk_error(&directory, error))? {
            let path = entry.map_err(|error| disk_error(&directory, error))?.path();
            let Some(id) = path.file_stem().and_then(|id| id.to_str()) else {
                continue;
            };
            if !is_simple_uuid(id)
                || !path
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("json"))
            {
                continue;
            }
            match load_snapshot(&path, id) {
                Ok(Some(snapshot)) => result.snapshots.push(snapshot),
                Ok(None) => (),
                Err(error) => result.warnings.push(error),
            }
        }
        result.snapshots.sort_by(|left, right| {
            right
                .created_utc
                .cmp(&left.created_utc)
                .then_with(|| left.id.cmp(&right.id))
        });
        Ok(result)
    }

    pub fn save_snapshot(&self, snapshot: &WorkspaceSnapshot) -> Result<(), ProfileError> {
        let directory = self.path().join(DIRECTORY);
        if !snapshot.validate(&snapshot.id) {
            return Err(invalid_document(&directory, "Invalid workspace snapshot."));
        }
        let _lock = self.lock_writer()?;
        let reset = self.path().join(REQUEST_FILE);
        if plain_path(&reset, false)? {
            return Err(invalid_document(&reset, "A profile reset is pending."));
        }
        if !plain_path(&directory, true)? {
            fs::create_dir(&directory).map_err(|error| disk_error(&directory, error))?;
        }
        let path = directory.join(format!("{}.json", snapshot.id));
        if plain_path(&path, false)? {
            load_snapshot(&path, &snapshot.id)?;
        }
        stage_document(&path, snapshot, MAX_DOCUMENT_BYTES)?.commit()
    }
}

fn load_snapshot(path: &Path, id: &str) -> Result<Option<WorkspaceSnapshot>, ProfileError> {
    if !plain_path(path, false)? {
        return Ok(None);
    }
    match read_document::<WorkspaceSnapshot>(path, VERSION)? {
        Some((snapshot, _)) if snapshot.validate(id) => Ok(Some(snapshot)),
        Some(_) => Err(invalid_document(path, "Invalid workspace snapshot.")),
        None => Ok(None),
    }
}
