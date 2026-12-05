use std::{collections::HashSet, io};

use windowdock_layout::{SplitPath, free_layout_slots};

use super::Session;

impl Session {
    pub(in crate::desktop) fn layout_roles(&self, workspace: &str) -> (Vec<String>, Vec<String>) {
        let mut roles = self
            .profile
            .groups
            .panels
            .iter()
            .filter(|panel| panel.workspace_id == workspace)
            .collect::<Vec<_>>();
        roles.sort_by_key(|panel| panel.order);
        roles
            .into_iter()
            .map(|panel| panel.id.clone())
            .partition(|id| self.live.contains_key(id))
    }

    pub(in crate::desktop) fn reconcile_workspace_layout(
        &mut self,
        workspace: &str,
    ) -> io::Result<()> {
        let Some(tab) = self
            .profile
            .settings
            .workspace(workspace)
            .filter(|tab| tab.layout == "custom")
        else {
            return Ok(());
        };
        let Some(before) = tab.split_area() else {
            return Ok(());
        };
        let mut tree = before.clone();
        let (live, pending) = self.layout_roles(workspace);
        if tree.reconcile(&live, &pending)
            && tree != before
            && let Some(tab) = self.profile.settings.workspace_mut(workspace)
        {
            tab.set_split_area(Some(&tree)).map_err(io::Error::other)?;
            self.changed();
        }
        Ok(())
    }

    fn incoming_panels(&self, ids: &[String], target: &str) -> Vec<usize> {
        let ids = ids.iter().map(String::as_str).collect::<HashSet<_>>();
        let mut incoming = self
            .profile
            .groups
            .panels
            .iter()
            .enumerate()
            .filter(|(_, panel)| {
                panel.workspace_id != target
                    && ids.contains(panel.id.as_str())
                    && self.live.contains_key(&panel.id)
            })
            .map(|(index, panel)| (index, panel.order))
            .collect::<Vec<_>>();
        incoming.sort_by_key(|&(_, slot)| slot);
        incoming.into_iter().map(|(index, _)| index).collect()
    }

    fn move_slots(&self, target: &str, count: usize) -> Option<Vec<usize>> {
        let tab = self.profile.settings.workspace(target)?;
        let occupied = self
            .live_panels()
            .filter(|panel| panel.workspace_id == tab.id)
            .map(|panel| panel.order)
            .collect::<Vec<_>>();
        if count == 0 || count > tab.capacity.saturating_sub(occupied.len()) {
            return None;
        }
        let slots = free_layout_slots(&occupied).take(count).collect::<Vec<_>>();
        (slots.len() == count).then_some(slots)
    }

    pub(in crate::desktop) fn can_move_panels(&self, ids: &[String], target: &str) -> bool {
        self.move_slots(target, self.incoming_panels(ids, target).len())
            .is_some()
    }

    pub(in crate::desktop) fn move_panels(
        &mut self,
        ids: &[String],
        target: &str,
    ) -> io::Result<bool> {
        let incoming = self.incoming_panels(ids, target);
        if incoming.is_empty() {
            return Ok(false);
        }
        let slots = self
            .move_slots(target, incoming.len())
            .ok_or_else(|| io::Error::other("The selected tab does not have enough free slots."))?;
        let mut origins = HashSet::new();
        let mut last = None;
        for (index, slot) in incoming.into_iter().zip(slots) {
            let panel = &mut self.profile.groups.panels[index];
            origins.insert(std::mem::replace(
                &mut panel.workspace_id,
                target.to_owned(),
            ));
            panel.order = slot;
            last = Some((panel.id.clone(), slot));
        }
        if let Some((id, slot)) = last {
            self.set_active(target, id, slot);
        }
        for origin in origins {
            if !self
                .profile
                .groups
                .panels
                .iter()
                .any(|panel| panel.workspace_id == origin)
                && let Some(tab) = self.profile.settings.workspace_mut(&origin)
            {
                tab.layout_slot_count = 0;
            }
            self.reconcile_workspace_layout(&origin)?;
        }
        self.reconcile_workspace_layout(target)?;
        self.zoomed = None;
        self.changed();
        Ok(true)
    }

    pub(in crate::desktop) fn move_panel_to_slot(&mut self, id: &str, slot: usize) -> bool {
        let tab = self.profile.settings.current();
        if slot >= tab.layout_slot_count || self.panels().iter().any(|panel| panel.order == slot) {
            return false;
        }
        let Some(panel) = self.profile.groups.panels.iter_mut().find(|panel| {
            panel.id == id && panel.workspace_id == tab.id && self.live.contains_key(id)
        }) else {
            return false;
        };
        panel.order = slot;
        self.changed();
        true
    }

    pub(in crate::desktop) fn move_panel_to_area(
        &mut self,
        id: &str,
        path: SplitPath,
    ) -> io::Result<bool> {
        let tab = self.profile.settings.current();
        let current = tab.id.clone();
        let Some(mut tree) = tab.split_area() else {
            return Ok(false);
        };
        if !self.live.contains_key(id)
            || !tree.area(path).is_some_and(|area| area.panel_id.is_none())
        {
            return Ok(false);
        }
        let source = tree
            .leaves()
            .find_map(|(path, area)| (area.panel_id.as_deref() == Some(id)).then_some(path));
        if source.is_some_and(|source| tree.swap(source, path))
            && let Some(tab) = self.profile.settings.workspace_mut(&current)
        {
            tab.set_split_area(Some(&tree)).map_err(io::Error::other)?;
            self.changed();
            return Ok(true);
        }
        Ok(false)
    }
}
