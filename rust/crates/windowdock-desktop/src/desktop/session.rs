use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io,
    os::windows::fs::OpenOptionsExt as _,
};

use windowdock_layout::{MAX_CAPACITY, choose_layout_slot};
use windowdock_profile::{Profile, ProfileStore, SavedPanel, new_id, now_utc_ticks};
use windowdock_projects::{
    ProcessIdentity, WindowObservation, match_running_roles_where, read_shortcuts,
};
use windowdock_windows::{DockHost, WindowCandidate, WindowHandle, enumerate_windows};

pub(super) struct Session {
    pub profile: Profile,
    pub host: DockHost,
    pub live: HashMap<String, WindowHandle>,
    pub zoomed: Option<String>,
    store: ProfileStore,
    _instance: File,
    dirty: bool,
}

impl Session {
    pub fn open(host: WindowHandle, store: ProfileStore) -> io::Result<Self> {
        fs::create_dir_all(store.path())?;
        let instance = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(store.path().join(".windowdock-rust-instance"))
            .map_err(|error| {
                if error.raw_os_error() == Some(32) {
                    io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        "This profile is already open in WindowDock.",
                    )
                } else {
                    error
                }
            })?;
        store.apply_pending_reset().map_err(io::Error::other)?;
        let loaded = store.load().map_err(io::Error::other)?;
        for warning in loaded.warnings {
            eprintln!("WindowDock profile: {warning}");
        }
        let mut host = DockHost::with_guardian(host, store.path())?;
        if let Err(error) = host.set_hover_enabled(loaded.profile.settings.hover_scroll) {
            eprintln!("WindowDock hover scroll: {error}");
        }
        Ok(Self {
            profile: loaded.profile,
            host,
            live: HashMap::new(),
            zoomed: None,
            store,
            _instance: instance,
            dirty: false,
        })
    }

    pub fn changed(&mut self) {
        self.dirty = true;
    }

    pub fn path(&self) -> &std::path::Path {
        self.store.path()
    }

    pub fn save(&mut self) -> io::Result<()> {
        if self.dirty {
            self.store.save(&self.profile).map_err(io::Error::other)?;
            self.dirty = false;
        }
        Ok(())
    }

    pub fn catalog(&self) -> io::Result<Vec<WindowCandidate>> {
        let mut candidates = enumerate_windows(false)?;
        candidates.retain(|candidate| {
            !candidate.process_name.eq_ignore_ascii_case("WindowDock")
                && !self.live.values().any(|handle| *handle == candidate.handle)
        });
        Ok(candidates)
    }

    pub fn select(&mut self, workspace: &str) {
        if self.profile.settings.selected_workspace != workspace
            && self.profile.settings.select_workspace(workspace)
        {
            self.zoomed = None;
            self.changed();
        }
    }

    pub fn add_tab(&mut self) {
        let name = format!("Tab {}", self.profile.settings.workspaces.len() + 1);
        let id = self.profile.settings.new_workspace(name).id.clone();
        self.select(&id);
    }

    pub fn collect(&mut self, candidates: Vec<WindowCandidate>) -> (usize, Vec<io::Error>) {
        let mut count = 0;
        let mut errors = Vec::new();
        for candidate in candidates {
            match self.attach(&candidate) {
                Ok(()) => count += 1,
                Err(error) => errors.push(error),
            }
        }
        (count, errors)
    }

    pub fn attach(&mut self, candidate: &WindowCandidate) -> io::Result<()> {
        let workspace = self.profile.settings.selected_workspace.clone();
        self.attach_into(candidate, &workspace).map(drop)
    }

    pub fn attach_into(
        &mut self,
        candidate: &WindowCandidate,
        workspace: &str,
    ) -> io::Result<String> {
        if self.live.values().any(|handle| *handle == candidate.handle) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "This window is already docked.",
            ));
        }
        let preferred = self
            .profile
            .settings
            .workspace(workspace)
            .ok_or_else(|| io::Error::other("The destination tab no longer exists."))?;
        let target = [preferred]
            .into_iter()
            .chain(
                self.profile
                    .settings
                    .workspaces
                    .iter()
                    .filter(|tab| tab.overflow_for.as_deref() == Some(preferred.id.as_str())),
            )
            .find_map(|tab| {
                self.available_slot(&tab.id, None)
                    .map(|slot| (tab.id.clone(), slot))
            });

        // Create a tab only after the backend has accepted this window.
        self.host.attach(candidate)?;
        let (workspace_id, order) = match target {
            Some(target) => target,
            None => {
                let source_id = preferred.id.clone();
                let name = format!(
                    "{} {}",
                    preferred.name,
                    2 + self
                        .profile
                        .settings
                        .workspaces
                        .iter()
                        .filter(|tab| tab.overflow_for.as_deref() == Some(source_id.as_str()))
                        .count()
                );
                let capacity = preferred.capacity;
                let tab = self.profile.settings.new_workspace(name);
                tab.overflow_for = Some(source_id);
                tab.capacity = capacity;
                (tab.id.clone(), 0)
            }
        };
        let id = new_id();
        self.profile.groups.panels.push(SavedPanel {
            id: id.clone(),
            workspace_id: workspace_id.clone(),
            order,
            handle: candidate.handle.0 as i64,
            process_id: candidate.process_id,
            process_start_ticks: candidate.process_start_ticks as i64,
            last_seen_utc: now_utc_ticks(),
            title: candidate.title.clone(),
            process_name: candidate.process_name.clone(),
            class_name: candidate.class_name.clone(),
            executable_path: (!candidate.executable_path.is_empty())
                .then(|| candidate.executable_path.clone()),
            ..SavedPanel::default()
        });
        self.live.insert(id.clone(), candidate.handle);
        self.set_active(&workspace_id, id.clone(), order);
        self.changed();
        Ok(id)
    }

    fn set_active(&mut self, workspace: &str, panel_id: String, slot: usize) {
        if let Some(tab) = self.profile.settings.workspace_mut(workspace) {
            tab.active_panel_id = Some(panel_id);
            tab.layout_slot_count = tab.layout_slot_count.max(slot + 1);
        }
    }

    pub fn available_slot(&self, workspace: &str, preferred: Option<usize>) -> Option<usize> {
        let tab = self.profile.settings.workspace(workspace)?;
        let (occupied, reserved): (Vec<_>, Vec<_>) = self
            .profile
            .groups
            .panels
            .iter()
            .filter(|panel| panel.workspace_id == tab.id)
            .partition(|panel| self.live.contains_key(&panel.id));
        if occupied.len() >= tab.capacity {
            return None;
        }
        let occupied = occupied
            .into_iter()
            .map(|panel| panel.order)
            .collect::<Vec<_>>();
        let reserved = reserved
            .into_iter()
            .map(|panel| panel.order)
            .collect::<Vec<_>>();
        choose_layout_slot(&occupied, &reserved, preferred)
    }

    pub fn reconnect(&mut self) -> io::Result<usize> {
        let candidates = self.catalog()?;
        let restorable: Vec<_> = self
            .profile
            .restorable_panels(now_utc_ticks())
            .filter(|panel| !panel.linked && !self.live.contains_key(&panel.id))
            .cloned()
            .collect();
        let observations = candidates.iter().map(observe_window).collect::<Vec<_>>();
        let mut attached = 0;
        let mut first_error = None;
        let shortcuts = read_shortcuts(&self.profile).map_err(io::Error::other)?;
        let matches = match_running_roles_where(&restorable, &observations, |role, candidate| {
            let Some(shortcut_id) = &role.recovery_shortcut_id else {
                return true;
            };
            if role.handle == candidate.handle
                && role.process_id == candidate.process.pid
                && role.process_start_ticks > 0
                && role.process_start_ticks == candidate.process.start_ticks
            {
                return true;
            }
            // A privately launched terminal can share its title, class, and image with a regular
            // terminal. A shortcut's explicit launch title is the only title hint trusted here.
            shortcuts
                .iter()
                .find(|shortcut| &shortcut.id == shortcut_id)
                .and_then(|shortcut| shortcut.launch_title.as_deref())
                .is_some_and(|title| !title.trim().is_empty() && title == candidate.title)
        });
        for matched in matches {
            if let Some(candidate) = candidates
                .iter()
                .find(|candidate| Some(candidate.handle.0 as i64) == matched.handle)
            {
                match self.attach_saved(matched.role_id, candidate) {
                    Ok(()) => attached += 1,
                    Err(error) => {
                        first_error.get_or_insert(error);
                    }
                }
            }
        }
        first_error.map_or(Ok(attached), Err)
    }

    pub fn attach_saved(&mut self, role: &str, candidate: &WindowCandidate) -> io::Result<()> {
        let index = self
            .profile
            .groups
            .panels
            .iter()
            .position(|panel| panel.id == role)
            .ok_or_else(|| io::Error::other("The saved window no longer exists."))?;
        let panel = &self.profile.groups.panels[index];
        if self.live.contains_key(role)
            || self.live.values().any(|handle| *handle == candidate.handle)
        {
            return Err(io::Error::other("The window is already connected."));
        }
        let workspace = panel.workspace_id.clone();
        let slot = self
            .available_slot(&workspace, Some(panel.order))
            .ok_or_else(|| io::Error::other("The saved window's tab has no free slots."))?;
        self.host.attach(candidate)?;
        let panel = &mut self.profile.groups.panels[index];
        panel.order = slot;
        panel.handle = candidate.handle.0 as i64;
        panel.process_id = candidate.process_id;
        panel.process_start_ticks = candidate.process_start_ticks as i64;
        panel.last_seen_utc = now_utc_ticks();
        panel.title.clone_from(&candidate.title);
        panel.class_name.clone_from(&candidate.class_name);
        panel.process_name.clone_from(&candidate.process_name);
        if !candidate.executable_path.is_empty() {
            panel.executable_path = Some(candidate.executable_path.clone());
        }
        self.live.insert(role.to_owned(), candidate.handle);
        if let Some(tab) = self.profile.settings.workspace_mut(&workspace) {
            tab.layout_slot_count = tab.layout_slot_count.max(slot + 1);
        }
        self.changed();
        Ok(())
    }

    pub fn prune_closed(&mut self) -> bool {
        let dead: Vec<_> = self
            .live
            .iter()
            .filter(|(_, handle)| !self.host.is_alive(**handle))
            .map(|(panel, handle)| (panel.clone(), *handle))
            .collect();
        for (panel, handle) in &dead {
            let _ = self.host.release(*handle);
            self.live.remove(panel);
            if self.zoomed.as_ref() == Some(panel) {
                self.zoomed = None;
            }
        }
        !dead.is_empty()
    }

    pub fn move_panel(&mut self, id: &str, workspace: &str) -> io::Result<()> {
        let slot = self
            .available_slot(workspace, None)
            .ok_or_else(|| io::Error::other("The selected tab has no free slots."))?;
        let panel = self
            .profile
            .groups
            .panels
            .iter_mut()
            .find(|panel| panel.id == id)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "The window is no longer available.",
                )
            })?;
        panel.workspace_id = workspace.to_owned();
        panel.order = slot;
        self.set_active(workspace, id.to_owned(), slot);
        self.zoomed = None;
        self.changed();
        Ok(())
    }

    pub fn swap_panels(&mut self, first: &str, second: &str) {
        let workspace_id = &self.profile.settings.selected_workspace;
        let first = self
            .profile
            .groups
            .panels
            .iter()
            .position(|panel| panel.id == first && &panel.workspace_id == workspace_id);
        let second = self
            .profile
            .groups
            .panels
            .iter()
            .position(|panel| panel.id == second && &panel.workspace_id == workspace_id);
        if let (Some(first), Some(second)) = (first, second) {
            let first_order = self.profile.groups.panels[first].order;
            self.profile.groups.panels[first].order = self.profile.groups.panels[second].order;
            self.profile.groups.panels[second].order = first_order;
            self.changed();
        }
    }

    pub fn release(&mut self, id: &str) -> io::Result<()> {
        if let Some(&handle) = self.live.get(id) {
            self.host.release(handle)?;
            self.live.remove(id);
        }
        self.profile.groups.panels.retain(|panel| panel.id != id);
        if self.zoomed.as_deref() == Some(id) {
            self.zoomed = None;
        }
        self.changed();
        Ok(())
    }

    pub fn panels(&self) -> Vec<&SavedPanel> {
        let workspace = &self.profile.settings.selected_workspace;
        let mut panes: Vec<_> = self
            .profile
            .groups
            .panels
            .iter()
            .filter(|panel| {
                &panel.workspace_id == workspace
                    && panel.order < MAX_CAPACITY
                    && self.live.contains_key(&panel.id)
            })
            .collect();
        panes.sort_by_key(|panel| panel.order);
        panes
    }
}

pub(super) fn observe_window(candidate: &WindowCandidate) -> WindowObservation {
    WindowObservation {
        handle: candidate.handle.0 as i64,
        process: ProcessIdentity {
            pid: candidate.process_id,
            start_ticks: candidate.process_start_ticks as i64,
        },
        process_name: candidate.process_name.clone(),
        class_name: candidate.class_name.clone(),
        title: candidate.title.clone(),
        executable: (!candidate.executable_path.is_empty())
            .then(|| candidate.executable_path.as_str().into()),
        terminal: candidate.is_terminal,
        ..WindowObservation::default()
    }
}
