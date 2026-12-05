use std::{
    collections::{BTreeMap, HashSet},
    fmt::Write as _,
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use windowdock_layout::Rect;

use crate::{MAX_CAPACITY, Profile, Settings, UNASSIGNED_SLOT, Workspace, model::null_default};

const RETAINED_DISPLAYS: usize = 12;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct DisplayLayoutProfile {
    pub topology: String,
    pub name: String,
    pub monitor_count: usize,
    #[serde(deserialize_with = "null_default")]
    tabs: Vec<DisplayTab>,
    #[serde(flatten)]
    extra: BTreeMap<String, Value>,
}

impl DisplayLayoutProfile {
    fn valid(&self) -> bool {
        self.topology.len() == 64
            && self.topology.bytes().all(|ch| ch.is_ascii_hexdigit())
            && valid_display_name(&self.name)
            && self.monitor_count > 0
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
struct DisplayTab {
    tab_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    display: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pinned_panel_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stack_panel_id: Option<String>,
    layout: String,
    columns: usize,
    master_ratio: f64,
    primary_ratio: f64,
    dual_ratio: f64,
    #[serde(deserialize_with = "null_default")]
    column_weights: Vec<f64>,
    #[serde(deserialize_with = "null_default")]
    row_weights: Vec<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    custom_layout: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    panel_slots: Option<Value>,
    slot_count: usize,
    #[serde(flatten)]
    extra: BTreeMap<String, Value>,
}

impl DisplayTab {
    fn capture(tab: &Workspace, slots: Vec<Value>, previous: Option<&Self>) -> Self {
        Self {
            tab_id: tab.id.clone(),
            display: tab.presentation_display.clone(),
            pinned_panel_id: tab.pinned_panel_id.clone(),
            stack_panel_id: tab.stack_panel_id.clone(),
            layout: tab.layout.clone(),
            columns: tab.columns,
            master_ratio: tab.master_ratio,
            primary_ratio: tab.primary_ratio,
            dual_ratio: tab.dual_ratio,
            column_weights: tab.column_weights.clone(),
            row_weights: tab.row_weights.clone(),
            custom_layout: tab.custom_layout.clone(),
            panel_slots: Some(Value::Array(slots)),
            slot_count: tab.layout_slot_count,
            extra: previous.map(|tab| tab.extra.clone()).unwrap_or_default(),
        }
    }

    fn restore(&self, tab: &mut Workspace) {
        tab.presentation_display = self
            .display
            .as_ref()
            .filter(|value| value.encode_utf16().count() <= 512)
            .cloned();
        tab.layout.clone_from(&self.layout);
        tab.columns = self.columns;
        tab.master_ratio = self.master_ratio;
        tab.primary_ratio = self.primary_ratio;
        tab.dual_ratio = self.dual_ratio;
        tab.column_weights.clone_from(&self.column_weights);
        tab.row_weights.clone_from(&self.row_weights);
        tab.custom_layout.clone_from(&self.custom_layout);
        if tab.split_area().is_none() {
            tab.custom_layout = None;
        }
        tab.pinned_panel_id.clone_from(&self.pinned_panel_id);
        tab.stack_panel_id.clone_from(&self.stack_panel_id);
        tab.normalize();
    }
}

/// Matches the released DataContract JSON hash, including ordinal sort and slash escaping.
pub fn display_layout_key(displays: &[String]) -> String {
    let mut keys: Vec<_> = displays.iter().map(String::as_str).collect();
    keys.sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
    keys.dedup();
    let encoded = serde_json::to_string(&keys)
        .expect("display keys serialize as JSON strings")
        .replace('/', "\\/");
    let digest = Sha256::digest(encoded.as_bytes());
    let mut hash = String::with_capacity(64);
    for byte in digest {
        write!(&mut hash, "{byte:02X}").expect("writing to a string does not fail");
    }
    hash
}

impl Profile {
    /// Apply the layout saved for this monitor set. Only slots belonging to a tab
    /// are restored, with live panels receiving priority over pending entries.
    pub fn switch_display_layout(
        &mut self,
        displays: &[String],
        default_name: &str,
        live: &HashSet<String>,
    ) -> serde_json::Result<bool> {
        if displays.is_empty() {
            return Ok(false);
        }
        let topology = display_layout_key(displays);
        if self.settings.active_display_layout.as_deref() == Some(&topology) {
            return Ok(false);
        }
        let had_layout = self
            .settings
            .read_display_layouts()
            .into_iter()
            .any(|layout| Some(&layout.topology) == self.settings.active_display_layout.as_ref());
        self.capture_current_display_layout()?;
        let layouts = self.settings.read_display_layouts();
        let selected = layouts
            .iter()
            .find(|layout| layout.topology == topology)
            .cloned()
            .unwrap_or_else(|| {
                let mut tabs = self.capture_display_tabs(None);
                if had_layout && displays.len() == 1 {
                    for tab in &mut tabs {
                        tab.display = None;
                    }
                }
                let name = distinct_name(default_name, &layouts);
                DisplayLayoutProfile {
                    topology: topology.clone(),
                    name,
                    monitor_count: displays.len(),
                    tabs,
                    ..DisplayLayoutProfile::default()
                }
            });

        for tab in &mut self.settings.workspaces {
            if let Some(layout) = selected.tabs.iter().find(|layout| layout.tab_id == tab.id) {
                layout.restore(tab);
                if let Some(slots) = &layout.panel_slots {
                    restore_slots(&mut self.groups.panels, tab, slots, layout.slot_count, live);
                }
            } else if tab
                .presentation_display
                .as_ref()
                .is_some_and(|display| displays.len() == 1 || !displays.contains(display))
            {
                tab.presentation_display = None;
            }
        }
        self.settings.active_display_layout = Some(topology);
        self.settings.set_display_layout(selected)?;
        Ok(true)
    }

    pub fn capture_current_display_layout(&mut self) -> serde_json::Result<()> {
        let Some(active) = self.settings.active_display_layout.as_deref() else {
            return Ok(());
        };
        let Some(mut profile) = self
            .settings
            .read_display_layouts()
            .into_iter()
            .rev()
            .find(|profile| profile.topology == active)
        else {
            return Ok(());
        };
        let updated = self.capture_display_tabs(Some(&profile));
        if updated != profile.tabs {
            profile.tabs = updated;
            self.settings.set_display_layout(profile)?;
        }
        Ok(())
    }

    fn capture_display_tabs(&self, last: Option<&DisplayLayoutProfile>) -> Vec<DisplayTab> {
        self.settings
            .workspaces
            .iter()
            .map(|tab| {
                let slots = self
                    .groups
                    .panels
                    .iter()
                    .filter(|panel| panel.workspace_id == tab.id && panel.order < MAX_CAPACITY)
                    .map(|panel| json!({ "Key": panel.id, "Value": panel.order }))
                    .collect();
                let previous = last
                    .and_then(|profile| profile.tabs.iter().find(|saved| saved.tab_id == tab.id));
                DisplayTab::capture(tab, slots, previous)
            })
            .collect()
    }
}

impl Settings {
    pub fn read_display_layouts(&self) -> Vec<DisplayLayoutProfile> {
        self.display_layout_profiles
            .iter()
            .filter_map(|value| {
                serde_json::from_value::<DisplayLayoutProfile>(value.clone())
                    .ok()
                    .filter(DisplayLayoutProfile::valid)
            })
            .collect()
    }

    pub fn rename_display_layout(&mut self, topology: &str, name: &str) -> bool {
        let Some(layout) = self
            .display_layout_profiles
            .iter_mut()
            .rev()
            .find(|layout| layout["Topology"].as_str() == Some(topology))
        else {
            return false;
        };
        let name = name.trim();
        if !valid_display_name(name) || layout["Name"].as_str() == Some(name) {
            return false;
        }
        layout["Name"] = name.into();
        true
    }

    fn set_display_layout(&mut self, layout: DisplayLayoutProfile) -> serde_json::Result<()> {
        let value = serde_json::to_value(&layout)?;
        let layouts = &mut self.display_layout_profiles;
        layouts.retain(|entry| entry["Topology"].as_str() != Some(&layout.topology));
        layouts.push(value);
        if layouts.len() > RETAINED_DISPLAYS {
            layouts.drain(..layouts.len() - RETAINED_DISPLAYS);
        }
        Ok(())
    }

    pub fn display_placement(&self, topology: &str) -> Option<DisplayPlacement> {
        self.display_placements
            .iter()
            .rev()
            .find(|entry| entry["Topology"].as_str() == Some(topology))
            .and_then(|entry| serde_json::from_value::<DisplayPlacement>(entry.clone()).ok())
            .filter(DisplayPlacement::valid)
    }

    pub fn remember_display_placement(
        &mut self,
        placement: DisplayPlacement,
    ) -> serde_json::Result<bool> {
        if !placement.valid()
            || self.display_placement(&placement.topology).as_ref() == Some(&placement)
        {
            return Ok(false);
        }
        let mut value = serde_json::to_value(&placement)?;
        let placements = &mut self.display_placements;
        if let Some(old) = placements
            .iter()
            .rev()
            .find(|entry| entry["Topology"].as_str() == Some(&placement.topology))
            .and_then(Value::as_object)
            && let Some(updated) = value.as_object_mut()
        {
            for (key, extra) in old {
                updated.entry(key.clone()).or_insert_with(|| extra.clone());
            }
        }
        placements.retain(|entry| entry["Topology"].as_str() != Some(&placement.topology));
        placements.push(value);
        if placements.len() > RETAINED_DISPLAYS {
            placements.drain(..placements.len() - RETAINED_DISPLAYS);
        }
        Ok(true)
    }
}

fn distinct_name(base: &str, profiles: &[DisplayLayoutProfile]) -> String {
    if !profiles.iter().any(|profile| profile.name == base) {
        return base.to_owned();
    }
    for suffix in 2..=(profiles.len() + 1) {
        let name = format!("{base} ({suffix})");
        if !profiles.iter().any(|profile| profile.name == name) {
            return name;
        }
    }
    format!("{base} ({})", profiles.len() + 2)
}

fn valid_display_name(name: &str) -> bool {
    !name.trim().is_empty() && name.encode_utf16().count() <= 48
}

fn restore_slots(
    panels: &mut [crate::SavedPanel],
    tab: &mut Workspace,
    saved: &Value,
    count: usize,
    live: &HashSet<String>,
) {
    let order = |id: &str| {
        saved
            .as_object()
            .and_then(|map| map.get(id)?.as_u64())
            .or_else(|| {
                saved
                    .as_array()?
                    .iter()
                    .find(|entry| entry["Key"].as_str() == Some(id))?["Value"]
                    .as_u64()
            })
            .and_then(|index| usize::try_from(index).ok())
            .filter(|&index| index < MAX_CAPACITY)
    };
    let mut free = [true; MAX_CAPACITY];
    tab.layout_slot_count = count.min(MAX_CAPACITY);
    for prioritize_live in [true, false] {
        // A newly added window keeps its current slot only after reserving the
        // recorded slots for windows in the same live or pending group.
        let mut unpositioned = Vec::new();
        for panel in panels.iter_mut().filter(|panel| {
            panel.workspace_id == tab.id && live.contains(&panel.id) == prioritize_live
        }) {
            if let Some(index) = order(&panel.id).filter(|&index| free[index]) {
                reserve_slot(panel, &mut free, &mut tab.layout_slot_count, index);
            } else {
                unpositioned.push(panel);
            }
        }
        for panel in unpositioned {
            reserve_slot(panel, &mut free, &mut tab.layout_slot_count, panel.order);
        }
    }
}

fn reserve_slot(
    panel: &mut crate::SavedPanel,
    free: &mut [bool; MAX_CAPACITY],
    count: &mut usize,
    wanted: usize,
) {
    if let Some(slot) = (wanted < free.len() && free[wanted])
        .then_some(wanted)
        .or_else(|| free.iter().position(|&slot| slot))
    {
        panel.order = slot;
        free[slot] = false;
        *count = (*count).max(slot + 1);
    } else {
        panel.order = UNASSIGNED_SLOT;
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct DisplayPlacement {
    pub topology: String,
    pub display: String,
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub height: f64,
    pub maximized: bool,
}

impl DisplayPlacement {
    fn valid(&self) -> bool {
        !self.topology.is_empty()
            && self.topology.encode_utf16().count() <= 2_000
            && self.left.is_finite()
            && self.top.is_finite()
            && self.width > 0.0
            && self.width < 20_000.0
            && self.height > 0.0
            && self.height < 20_000.0
    }

    pub fn restore(&self, area: Rect, scale: f64) -> Option<Rect> {
        if !self.valid()
            || area.width <= 0
            || area.height <= 0
            || !scale.is_finite()
            || scale <= 0.0
        {
            return None;
        }
        let display = |value: f64, min: i32, max: i32| {
            (value * scale)
                .round_ties_even()
                .clamp(f64::from(min), f64::from(max)) as i32
        };
        let width = display(self.width, 1, area.width);
        let height = display(self.height, 1, area.height);
        let x = area
            .x
            .saturating_add(display(self.left, 0, area.width - width));
        let y = area
            .y
            .saturating_add(display(self.top, 0, area.height - height));
        Some(Rect::new(x, y, width, height))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SavedPanel;
    use windowdock_layout::SplitArea;

    #[test]
    fn topology_hash_is_compatible_with_released_data_contract() {
        let displays = [
            String::from("Screen/External"),
            String::from(r"\\.\DISPLAY1"),
            String::from("Láp Töp"),
        ];
        assert_eq!(
            display_layout_key(&displays),
            "F4A9A9338FB30C9F34C32FD5ED801EFE664C34427E545F4AB9CADA478695A232"
        );
    }

    #[test]
    fn docking_switch_restores_tab_placement_splits_and_saved_slots() {
        let mut profile = Profile::default();
        let id = profile.settings.selected_workspace.clone();
        profile.groups.panels = [("second", 5), ("first", 2), ("pending", 1)]
            .into_iter()
            .map(|(panel, slot)| SavedPanel {
                id: panel.to_owned(),
                workspace_id: id.clone(),
                order: slot,
                ..SavedPanel::default()
            })
            .collect();
        let live = HashSet::from(["first".to_owned(), "second".to_owned()]);
        let dock = ["Laptop panel".to_owned(), "Dock display".to_owned()];
        let laptop = [dock[0].clone()];
        let split = SplitArea::from_panels(&["first".to_owned(), "second".to_owned()]).unwrap();
        let tab = profile.settings.workspace_mut(&id).unwrap();
        tab.presentation_display = Some(dock[1].clone());
        tab.layout = "custom".into();
        tab.master_ratio = 0.67;
        tab.layout_slot_count = 8;
        tab.pinned_panel_id = Some("second".into());
        tab.set_split_area(Some(&split)).unwrap();
        assert!(profile.switch_display_layout(&dock, "Dock", &live).unwrap());
        assert!(
            profile
                .switch_display_layout(&laptop, "Laptop", &live)
                .unwrap()
        );
        let tab = profile.settings.workspace_mut(&id).unwrap();
        assert_eq!(tab.presentation_display, None);
        tab.layout = "dual".into();
        tab.dual_ratio = 0.48;
        tab.pinned_panel_id = None;
        profile.groups.panels[0].order = 0;
        profile.groups.panels[1].order = 4;
        assert!(profile.switch_display_layout(&dock, "Dock", &live).unwrap());
        let tab = profile.settings.current();
        assert_eq!(tab.presentation_display.as_deref(), Some("Dock display"));
        assert_eq!(tab.layout, "custom");
        assert_eq!(tab.split_area(), Some(split));
        assert_eq!(tab.pinned_panel_id.as_deref(), Some("second"));
        assert_eq!(tab.layout_slot_count, 8);
        assert!((tab.master_ratio - 0.67).abs() < f64::EPSILON);
        assert_eq!(
            profile
                .groups
                .panels
                .iter()
                .map(|panel| panel.order)
                .collect::<Vec<_>>(),
            [5, 2, 1]
        );
        let key = display_layout_key(&dock);
        let stored = profile
            .settings
            .display_layout_profiles
            .iter()
            .find(|saved| saved["Topology"] == key)
            .unwrap();
        assert_eq!(
            stored["Tabs"][0]["PanelSlots"][0],
            json!({"Key": "second", "Value": 5})
        );
        assert!(profile.settings.rename_display_layout(&key, "Studio"));
        assert!(!profile.settings.rename_display_layout(&key, "   "));
        assert!(
            profile
                .switch_display_layout(&laptop, "Laptop", &live)
                .unwrap()
        );
        assert_eq!(profile.settings.current().layout, "dual");
        assert!((profile.settings.current().dual_ratio - 0.48).abs() < f64::EPSILON);
        assert!(
            profile
                .settings
                .read_display_layouts()
                .into_iter()
                .any(|saved| saved.name == "Studio")
        );
    }

    #[test]
    fn topology_restore_reserves_saved_pending_slots_before_new_pending_windows() {
        let mut profile = Profile::default();
        let tab = profile.settings.current().id.clone();
        let screens = ["Laptop".to_owned(), "Dock".to_owned()];
        let pending = HashSet::new();
        profile.groups.panels.push(SavedPanel {
            id: "Saved".into(),
            workspace_id: tab.clone(),
            order: 1,
            ..SavedPanel::default()
        });
        profile
            .switch_display_layout(&screens, "Dock", &pending)
            .unwrap();
        profile
            .switch_display_layout(&screens[..1], "Laptop", &pending)
            .unwrap();
        profile.groups.panels[0].order = 0;
        profile.groups.panels.insert(
            0,
            SavedPanel {
                id: "Added on laptop".into(),
                workspace_id: tab,
                order: 1,
                ..SavedPanel::default()
            },
        );

        let mut with_live_panel = profile.clone();
        profile
            .switch_display_layout(&screens, "Dock", &pending)
            .unwrap();
        assert_eq!(profile.groups.panels[1].order, 1);
        assert_eq!(profile.groups.panels[0].order, 0);

        let live = HashSet::from(["Added on laptop".to_owned()]);
        with_live_panel
            .switch_display_layout(&screens, "Dock", &live)
            .unwrap();
        assert_eq!(with_live_panel.groups.panels[0].order, 1);
        assert_eq!(with_live_panel.groups.panels[1].order, 0);
    }

    #[test]
    fn placement_clamps_on_scaled_monitor_and_keeps_unrecognized_fields() {
        let mut settings = Settings::default();
        settings.display_placements.push(json!({
            "Topology": "dock",
            "Display": "Monitor",
            "Left": 20.0,
            "Top": 20.0,
            "Width": 980.0,
            "Height": 639.0,
            "Maximized": false,
            "FuturePlacement": true
        }));
        let mut placement = settings.display_placement("dock").unwrap();
        placement.left = 800.0;
        placement.top = -10.0;
        placement.maximized = true;
        assert_eq!(
            placement.restore(Rect::new(-1600, 100, 1600, 900), 1.5),
            Some(Rect::new(-1470, 100, 1470, 900))
        );
        assert!(
            settings
                .remember_display_placement(placement.clone())
                .unwrap()
        );
        assert!(!settings.remember_display_placement(placement).unwrap());
        assert_eq!(settings.display_placements[0]["FuturePlacement"], true);
    }
}
