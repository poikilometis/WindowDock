use std::{collections::HashSet, io};

use windows_sys::Win32::Foundation::HWND;

use super::Desktop;
use crate::desktop::{dialogs::rename_tab, ui::redraw};

impl Desktop {
    pub(super) fn set_hover_scroll(&mut self, enabled: bool) -> io::Result<bool> {
        self.session.host.set_hover_enabled(enabled)?;
        self.session.profile.settings.hover_scroll = enabled;
        self.session.changed();
        self.session.save()?;
        Ok(false)
    }

    pub(super) fn set_restore_on_startup(&mut self, enabled: bool) -> io::Result<bool> {
        self.session.profile.settings.restore_groups = enabled;
        self.session.changed();
        self.session.save()?;
        Ok(false)
    }

    pub(super) fn rename_workspace(&mut self, owner: HWND, id: &str) -> io::Result<bool> {
        let Some(tab) = self.session.profile.settings.workspace(id) else {
            return Ok(false);
        };
        let Some(name) = rename_tab(
            owner,
            self.locale.get("MainWindowCommands.RenameTab"),
            self.locale.get("WorkspaceSession.TabName"),
            &tab.name,
            self.locale.get("BackgroundWindow.Save"),
            self.locale.get("EditorWindow.Cancel"),
        )?
        .filter(|name| *name != tab.name) else {
            return Ok(false);
        };
        let checkpoint = self
            .session
            .checkpoint(self.locale.get("WorkspaceSession.TabName"));
        if let Some(tab) = self.session.profile.settings.workspace_mut(id) {
            tab.name = name;
        }
        self.session.changed();
        self.session.record(checkpoint);
        Ok(true)
    }

    pub(super) fn rename_panel(&mut self, owner: HWND, id: &str) -> io::Result<bool> {
        let Some(panel) = self.session.live_panels().find(|panel| panel.id == id) else {
            return Ok(false);
        };
        let caption = if panel.alias.is_empty() {
            &panel.title
        } else {
            &panel.alias
        };
        let title = self.locale.get("WorkspaceSession.PanelName");
        let Some(name) = rename_tab(
            owner,
            title,
            self.locale.get("EditorWindow.Name"),
            caption,
            self.locale.get("BackgroundWindow.Save"),
            self.locale.get("EditorWindow.Cancel"),
        )?
        .filter(|name| name != caption) else {
            return Ok(false);
        };
        let checkpoint = self.session.checkpoint(title);
        if let Some(panel) = self
            .session
            .profile
            .groups
            .panels
            .iter_mut()
            .find(|panel| panel.id == id)
        {
            panel.alias = if panel.title == name {
                String::new()
            } else {
                name
            };
        }
        self.session.changed();
        self.session.record(checkpoint);
        Ok(true)
    }

    pub(super) fn panel_is_pinned(&self, id: &str) -> bool {
        self.session
            .live_panels()
            .find(|panel| panel.id == id)
            .and_then(|panel| self.session.profile.settings.workspace(&panel.workspace_id))
            .is_some_and(|tab| tab.pinned_panel_id.as_deref() == Some(id))
    }

    pub(super) fn toggle_pinned_panel(&mut self, id: &str) -> io::Result<bool> {
        let Some(tab_id) = self
            .session
            .live_panels()
            .find(|panel| panel.id == id)
            .map(|panel| panel.workspace_id.clone())
        else {
            return Ok(false);
        };
        let checkpoint = self
            .session
            .checkpoint(self.locale.get("Workflow.PinPanel"));
        let Some(tab) = self.session.profile.settings.workspace_mut(&tab_id) else {
            return Ok(false);
        };
        tab.pinned_panel_id = (tab.pinned_panel_id.as_deref() != Some(id)).then(|| id.to_owned());
        self.session.changed();
        self.session.record(checkpoint);
        Ok(true)
    }

    pub(super) fn panel_needs_attention(&self, id: &str) -> bool {
        self.agents
            .as_ref()
            .and_then(|agents| agents.activity.panel(id))
            .is_some_and(windowdock_agent::PanelActivity::is_attention_badge)
    }

    pub(super) fn workspace_needs_attention(&self, id: &str) -> bool {
        self.session
            .live_panels()
            .any(|panel| panel.workspace_id == id && self.panel_needs_attention(&panel.id))
    }

    pub(super) fn clear_panel_attention(&mut self, id: &str) {
        if self
            .agents
            .as_mut()
            .is_some_and(|agents| agents.activity.clear_panel_attention(id))
        {
            self.repaint_workspace_attention();
        }
    }

    pub(super) fn repaint_workspace_attention(&self) {
        for (_, button) in &self.tabs {
            redraw(button.hwnd);
        }
    }

    pub(super) fn release_tab(&mut self, id: &str, close: bool) -> io::Result<bool> {
        if self.session.profile.settings.workspace(id).is_none() {
            return Ok(false);
        }
        let label = if close {
            "WorkspaceSession.CloseTab"
        } else {
            "WorkspaceSession.UndockWindows"
        };
        let checkpoint = if close {
            self.session
                .checkpoint_with_display_layouts(self.locale.get(label))
        } else {
            self.session.checkpoint(self.locale.get(label))
        };
        let ids = self
            .session
            .profile
            .groups
            .panels
            .iter()
            .filter(|panel| panel.workspace_id == id && self.session.live.contains_key(&panel.id))
            .map(|panel| panel.id.clone())
            .collect::<Vec<_>>();
        let (released, failure) = self.release_panes(&ids);
        let mut changed = !released.is_empty();
        if close && failure.is_none() && self.session.profile.settings.workspaces.len() > 1 {
            self.delete_empty_tab(id);
            changed = true;
        } else if changed {
            self.clean_released_placement(id, &released);
        }
        if changed {
            self.session.record(checkpoint);
            if let Some(agents) = &mut self.agents {
                agents.prune_closed(&self.session);
            }
        }
        if let Some(error) = failure {
            self.set_status(error.to_string());
        } else if changed {
            self.set_status(String::new());
        }
        Ok(changed)
    }

    fn release_panes(&mut self, ids: &[String]) -> (HashSet<String>, Option<io::Error>) {
        let mut released = HashSet::with_capacity(ids.len());
        let mut failure = None;
        for id in ids {
            match self.session.release(id) {
                Ok(()) => {
                    released.insert(id.clone());
                }
                Err(error) => {
                    failure.get_or_insert(error);
                }
            }
        }
        (released, failure)
    }

    fn clean_released_placement(&mut self, tab: &str, ids: &HashSet<String>) {
        let profile = &mut self.session.profile;
        let has_roles = profile
            .groups
            .panels
            .iter()
            .any(|panel| panel.workspace_id == tab);
        let Some(tab) = profile.settings.workspace_mut(tab) else {
            return;
        };
        for reference in [
            &mut tab.active_panel_id,
            &mut tab.stack_panel_id,
            &mut tab.pinned_panel_id,
        ] {
            if reference.as_ref().is_some_and(|id| ids.contains(id)) {
                *reference = None;
            }
        }
        if !has_roles {
            tab.layout_slot_count = 0;
        }
    }

    fn delete_empty_tab(&mut self, id: &str) {
        let profile = &mut self.session.profile;
        profile
            .groups
            .panels
            .retain(|panel| panel.workspace_id != id);
        profile.settings.workspaces.retain(|tab| tab.id != id);
        for layout in &mut profile.settings.display_layout_profiles {
            if let Some(tabs) = layout
                .get_mut("Tabs")
                .and_then(serde_json::Value::as_array_mut)
            {
                tabs.retain(|tab| tab["TabId"].as_str() != Some(id));
            }
        }
        if profile.settings.selected_workspace == id {
            let first = profile.settings.workspaces[0].id.clone();
            self.session.select(&first);
            self.scroll = 0;
        }
        self.session.changed();
    }
}
