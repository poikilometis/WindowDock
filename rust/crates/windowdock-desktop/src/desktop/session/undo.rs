use std::{collections::HashMap, io};

use windowdock_profile::{SavedPanel, Workspace};
use windowdock_windows::{WindowHandle, candidate_for};

use super::{Session, capture};

const HISTORY_LIMIT: usize = 20;

pub(in crate::desktop) struct UndoFrame {
    name: String,
    workspaces: Vec<Workspace>,
    selected: String,
    panels: Vec<SavedPanel>,
    live: HashMap<String, WindowHandle>,
    rules: Option<Vec<serde_json::Value>>,
    display_layouts: Option<Vec<serde_json::Value>>,
}

impl Session {
    pub fn forget_conversation_ids(&mut self) {
        for panel in &mut self.profile.groups.panels {
            panel.agent_sessions.clear();
        }
        for frame in &mut self.undo {
            for panel in &mut frame.panels {
                panel.agent_sessions.clear();
            }
        }
        self.changed();
    }

    pub fn checkpoint(&self, name: &str) -> UndoFrame {
        UndoFrame {
            name: name.to_owned(),
            workspaces: self.profile.settings.workspaces.clone(),
            selected: self.profile.settings.selected_workspace.clone(),
            panels: self.profile.groups.panels.clone(),
            live: self.live.clone(),
            rules: None,
            display_layouts: None,
        }
    }

    pub fn checkpoint_with_rules(&self, name: &str) -> UndoFrame {
        let mut frame = self.checkpoint(name);
        frame.rules = Some(self.profile.settings.rules.clone());
        frame
    }

    pub fn checkpoint_with_display_layouts(&self, name: &str) -> UndoFrame {
        let mut frame = self.checkpoint(name);
        frame.display_layouts = Some(self.profile.settings.display_layout_profiles.clone());
        frame
    }

    pub fn record(&mut self, frame: UndoFrame) {
        if self.undo.len() == HISTORY_LIMIT {
            self.undo.remove(0);
        }
        self.undo.push(frame);
    }

    pub fn undo_name(&self) -> Option<&str> {
        self.undo.last().map(|frame| frame.name.as_str())
    }

    /// Restore the workspace model and reconnect only the exact formerly live HWNDs.
    /// An unavailable window remains pending. A failed detach leaves the current
    /// set of tabs intact, so owned foreign windows remain accessible.
    pub fn undo(&mut self) -> io::Result<Option<(String, usize)>> {
        let Some(frame) = self.undo.pop() else {
            return Ok(None);
        };
        let added = self
            .live
            .iter()
            .filter(|(id, handle)| frame.live.get(*id) != Some(*handle))
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        for id in added {
            if let Err(error) = self.release(&id) {
                self.undo.push(frame);
                return Err(error);
            }
        }
        let mut to_reconnect = Vec::new();
        let mut unavailable = 0;
        for old in &frame.panels {
            let Some(&handle) = frame.live.get(&old.id) else {
                continue;
            };
            if self.live.contains_key(&old.id) {
                if self.linked.contains_key(&handle) && !old.linked {
                    if let Some(window) = self.linked.get(&handle)
                        && self.host.attach(window).is_ok()
                    {
                        self.linked.remove(&handle);
                    }
                } else if old.linked && !self.linked.contains_key(&handle) {
                    let _ = self.keep_external(&old.id);
                }
                if self.live.contains_key(&old.id) {
                    continue;
                }
            }
            if let Some(candidate) = candidate_for(handle, true).filter(|window| {
                window.process_start_ticks != 0
                    && window.process_id == old.process_id
                    && window.process_start_ticks as i64 == old.process_start_ticks
                    && window.class_name == old.class_name
            }) {
                to_reconnect.push((old.id.clone(), candidate));
            } else {
                unavailable += 1;
            }
        }
        self.profile.settings.workspaces = frame.workspaces;
        let selected = self.profile.settings.select_workspace(&frame.selected);
        if !selected {
            self.profile.settings.selected_workspace = self.profile.settings.current().id.clone();
        }
        self.profile.groups.panels = frame.panels;
        if let Some(rules) = frame.rules {
            self.profile.settings.rules = rules;
        }
        if let Some(layouts) = frame.display_layouts {
            self.profile.settings.display_layout_profiles = layouts;
        }
        for panel in &mut self.profile.groups.panels {
            if let Some(handle) = self.live.get(&panel.id) {
                panel.linked = self.linked.contains_key(handle);
            }
        }
        for (role, candidate) in to_reconnect {
            if self.attach_saved(&role, &candidate).is_ok() {
                let identity = capture::identity(&candidate);
                self.profile
                    .groups
                    .suppressed
                    .retain(|value| *value != identity);
            } else {
                unavailable += 1;
            }
        }
        self.zoomed = None;
        self.changed();
        Ok(Some((frame.name, unavailable)))
    }
}
