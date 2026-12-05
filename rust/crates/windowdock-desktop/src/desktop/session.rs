use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io,
    os::windows::fs::OpenOptionsExt as _,
};

use windowdock_layout::{MAX_CAPACITY, choose_layout_slot};
use windowdock_profile::{Profile, ProfileStore, SavedPanel, new_id, now_utc_ticks};
use windowdock_projects::{
    ProcessIdentity, WindowObservation, match_running_roles_with_shortcuts, read_shortcuts,
};
use windowdock_windows::{
    DockHost, WindowCandidate, WindowHandle, activate_external, candidate_for, enumerate_windows,
};

mod arrangement;
mod capture;
mod persistence;
mod undo;
pub(super) use capture::{
    CaptureOptions, CaptureResult, CaptureState, Rule, RuleDecision, evaluate_rules, matches_query,
};
pub(super) use undo::UndoFrame;

#[derive(Clone, Copy)]
pub(super) enum Destination {
    Exact,
    Overflow { create: bool },
}

pub(super) struct SavedWindowMatch<'a> {
    pub id: String,
    pub candidate: Option<&'a WindowCandidate>,
    pub count: usize,
}

pub(super) struct Session {
    pub profile: Profile,
    pub host: DockHost,
    pub live: HashMap<String, WindowHandle>,
    pub linked: HashMap<WindowHandle, WindowCandidate>,
    pub zoomed: Option<String>,
    capture: capture::Capture,
    undo: Vec<undo::UndoFrame>,
    store: ProfileStore,
    autosave: persistence::Autosave,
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
            linked: HashMap::new(),
            zoomed: None,
            capture: capture::Capture::default(),
            undo: Vec::new(),
            store,
            autosave: persistence::Autosave::default(),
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
        // A manual save must wait for the earlier snapshot before replacing it.
        if self.autosave.finish().is_err() {
            self.dirty = true;
        }
        if self.dirty {
            self.profile
                .capture_current_display_layout()
                .map_err(io::Error::other)?;
            self.store.save(&self.profile).map_err(io::Error::other)?;
            self.dirty = false;
        }
        Ok(())
    }

    pub fn autosave(&mut self) -> io::Result<()> {
        if self.autosave.is_running() {
            return Ok(());
        }
        if let Err(error) = self.autosave.finish() {
            self.dirty = true;
            return Err(error);
        }
        if self.dirty {
            self.profile
                .capture_current_display_layout()
                .map_err(io::Error::other)?;
            self.autosave
                .start(self.store.clone(), self.profile.clone())?;
            self.dirty = false;
        }
        Ok(())
    }

    pub fn catalog_including_minimized(
        &self,
        include_minimized: bool,
    ) -> io::Result<Vec<WindowCandidate>> {
        let mut candidates = enumerate_windows(include_minimized)?;
        candidates.retain(|candidate| self.can_capture(candidate));
        Ok(candidates)
    }

    pub fn can_capture(&self, candidate: &WindowCandidate) -> bool {
        !candidate.process_name.eq_ignore_ascii_case("WindowDock")
            && !self.live.values().any(|handle| *handle == candidate.handle)
    }

    pub fn native_alive(&self, handle: WindowHandle) -> bool {
        self.linked
            .get(&handle)
            .map_or_else(|| self.host.is_alive(handle), WindowCandidate::is_alive)
    }

    pub fn activate(&self, handle: WindowHandle) -> io::Result<bool> {
        if let Some(window) = self.linked.get(&handle) {
            activate_external(window)
        } else {
            self.host.activate(handle)
        }
    }

    pub fn remember_activation(&mut self, id: &str) {
        let Some(index) = self
            .profile
            .groups
            .panels
            .iter()
            .position(|panel| panel.id == id)
        else {
            return;
        };
        let panel = &self.profile.groups.panels[index];
        let latest = self
            .profile
            .groups
            .panels
            .iter()
            .filter(|panel| self.live.contains_key(&panel.id))
            .max_by_key(|panel| panel.activated_utc)
            .map(|panel| panel.id.as_str());
        if latest == Some(id)
            && self
                .profile
                .settings
                .workspace(&panel.workspace_id)
                .is_some_and(|tab| tab.active_panel_id.as_deref() == Some(id))
        {
            return;
        }
        let panel = &mut self.profile.groups.panels[index];
        panel.activated_utc = now_utc_ticks();
        if let Some(tab) = self.profile.settings.workspace_mut(&panel.workspace_id) {
            tab.active_panel_id = Some(id.to_owned());
            tab.stack_panel_id = Some(id.to_owned());
        }
        self.changed();
    }

    pub fn select(&mut self, workspace: &str) {
        if self.profile.settings.selected_workspace != workspace
            && self.profile.settings.select_workspace(workspace)
        {
            self.zoomed = None;
            self.changed();
        }
    }

    pub fn add_tab(&mut self, tab_label: &str) {
        let name = format!("{tab_label} {}", self.profile.settings.workspaces.len() + 1);
        let id = self.profile.settings.new_workspace(name).id.clone();
        self.select(&id);
    }

    pub fn attach_into(
        &mut self,
        candidate: &WindowCandidate,
        workspace: &str,
    ) -> io::Result<String> {
        self.attach_with(
            candidate,
            workspace,
            Destination::Overflow { create: true },
            false,
            None,
        )
    }

    pub fn attach_with(
        &mut self,
        candidate: &WindowCandidate,
        workspace: &str,
        destination: Destination,
        linked: bool,
        directory: Option<String>,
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
        let target = self.destination_slot(workspace, destination);
        if target.is_none() && !matches!(destination, Destination::Overflow { create: true }) {
            return Err(io::Error::other("The destination tab has no free slots."));
        }
        let (source_id, capacity) = (preferred.id.clone(), preferred.capacity);

        // Create a tab only after the backend has accepted this window.
        self.claim_candidate(candidate, linked)?;
        let (workspace_id, order) = match target {
            Some(target) => target,
            None => {
                let preferred = self
                    .profile
                    .settings
                    .workspace(&source_id)
                    .expect("tab stayed put");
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
            linked,
            project_directory: directory,
            executable_path: (!candidate.executable_path.is_empty())
                .then(|| candidate.executable_path.clone()),
            ..SavedPanel::default()
        });
        let identity = capture::identity(candidate);
        self.profile
            .groups
            .suppressed
            .retain(|value| *value != identity);
        self.live.insert(id.clone(), candidate.handle);
        self.set_active(&workspace_id, id.clone(), order);
        self.changed();
        Ok(id)
    }

    pub fn destination_slot(
        &self,
        workspace: &str,
        destination: Destination,
    ) -> Option<(String, usize)> {
        self.available_slot(workspace, None)
            .map(|slot| (workspace.to_owned(), slot))
            .or_else(|| {
                if matches!(destination, Destination::Exact) {
                    return None;
                }
                self.profile
                    .settings
                    .workspaces
                    .iter()
                    .filter(|tab| tab.overflow_for.as_deref() == Some(workspace))
                    .find_map(|tab| {
                        self.available_slot(&tab.id, None)
                            .map(|slot| (tab.id.clone(), slot))
                    })
            })
    }

    fn claim_candidate(&mut self, candidate: &WindowCandidate, linked: bool) -> io::Result<()> {
        if linked {
            let live = candidate_for(candidate.handle, true)
                .filter(|_| candidate.is_alive())
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        "The linked window is no longer available.",
                    )
                })?;
            self.linked.insert(candidate.handle, live);
            Ok(())
        } else {
            self.host.attach(candidate)
        }
    }

    pub fn keep_external(&mut self, id: &str) -> io::Result<()> {
        let Some(&handle) = self.live.get(id) else {
            return Err(io::Error::other("The window is no longer available."));
        };
        if self.linked.contains_key(&handle) {
            return Ok(());
        }
        let panel = self
            .profile
            .groups
            .panels
            .iter()
            .find(|panel| panel.id == id)
            .ok_or_else(|| io::Error::other("The panel is no longer available."))?;
        let expected = (
            panel.process_id,
            panel.process_start_ticks,
            panel.class_name.clone(),
        );
        self.host.release(handle)?;
        let Some(candidate) = candidate_for(handle, true).filter(|candidate| {
            candidate.process_id == expected.0
                && candidate.process_start_ticks as i64 == expected.1
                && candidate.class_name == expected.2
        }) else {
            self.live.remove(id);
            return Err(io::Error::other(
                "The returned window is no longer available.",
            ));
        };
        self.linked.insert(handle, candidate);
        if let Some(panel) = self
            .profile
            .groups
            .panels
            .iter_mut()
            .find(|panel| panel.id == id)
        {
            panel.linked = true;
        }
        self.changed();
        Ok(())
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

    pub fn reconnect_scoped(&mut self, roles: Option<&HashSet<String>>) -> io::Result<usize> {
        let candidates = self.catalog_including_minimized(true)?;
        let mut attached = 0;
        let mut first_error = None;
        for matched in self.saved_window_matches(&candidates)? {
            if roles.is_some_and(|roles| !roles.contains(&matched.id)) {
                continue;
            }
            if let Some(candidate) = matched.candidate {
                match self.attach_saved(&matched.id, candidate) {
                    Ok(()) => attached += 1,
                    Err(error) => {
                        first_error.get_or_insert(error);
                    }
                }
            }
        }
        first_error.map_or(Ok(attached), Err)
    }

    pub fn saved_window_matches<'a>(
        &self,
        candidates: &'a [WindowCandidate],
    ) -> io::Result<Vec<SavedWindowMatch<'a>>> {
        let restorable: Vec<_> = self
            .profile
            .restorable_panels(now_utc_ticks())
            .filter(|panel| !self.live.contains_key(&panel.id))
            .cloned()
            .collect();
        let suppressed = self
            .profile
            .groups
            .suppressed
            .iter()
            .collect::<HashSet<_>>();
        let observations = candidates
            .iter()
            .filter(|candidate| !suppressed.contains(&capture::identity(candidate)))
            .map(observe_window)
            .collect::<Vec<_>>();
        let shortcuts = read_shortcuts(&self.profile).map_err(io::Error::other)?;
        let matches = match_running_roles_with_shortcuts(&restorable, &observations, &shortcuts);
        Ok(matches
            .into_iter()
            .map(|matched| SavedWindowMatch {
                id: matched.role_id.to_owned(),
                candidate: matched.handle.and_then(|handle| {
                    candidates
                        .iter()
                        .find(|candidate| candidate.handle.0 as i64 == handle)
                }),
                count: matched.candidate_count,
            })
            .collect())
    }

    pub fn attach_saved(&mut self, role: &str, candidate: &WindowCandidate) -> io::Result<()> {
        self.attach_saved_inner(role, candidate, false, None)
    }

    pub fn attach_saved_in_mode(
        &mut self,
        role: &str,
        candidate: &WindowCandidate,
        linked: bool,
    ) -> io::Result<()> {
        self.attach_saved_inner(role, candidate, false, Some(linked))
    }

    pub fn replace_saved(&mut self, role: &str, candidate: &WindowCandidate) -> io::Result<()> {
        self.attach_saved_inner(role, candidate, true, None)
    }

    fn attach_saved_inner(
        &mut self,
        role: &str,
        candidate: &WindowCandidate,
        replace: bool,
        linked: Option<bool>,
    ) -> io::Result<()> {
        let index = self
            .profile
            .groups
            .panels
            .iter()
            .position(|panel| panel.id == role)
            .ok_or_else(|| io::Error::other("The saved window no longer exists."))?;
        let panel = &self.profile.groups.panels[index];
        let previous = self.live.get(role).copied();
        if previous.is_some() && !replace
            || self.live.values().any(|handle| *handle == candidate.handle)
        {
            return Err(io::Error::other("The window is already connected."));
        }
        let workspace = panel.workspace_id.clone();
        let linked = linked.unwrap_or(panel.linked);
        let slot = if previous.is_some() {
            panel.order
        } else {
            self.available_slot(&workspace, Some(panel.order))
                .ok_or_else(|| io::Error::other("The saved window's tab has no free slots."))?
        };
        self.claim_candidate(candidate, linked)?;
        if let Some(previous) = previous {
            if let Err(error) = self.unclaim(previous) {
                let _ = self.unclaim(candidate.handle);
                return Err(error);
            }
            self.suppress(index);
        }
        let panel = &mut self.profile.groups.panels[index];
        panel.order = slot;
        panel.linked = linked;
        if !is_original_window(
            panel,
            candidate.handle.0 as i64,
            candidate.process_id,
            candidate.process_start_ticks as i64,
        ) {
            panel.agent_id = None;
        }
        identify_panel(panel, candidate);
        self.live.insert(role.to_owned(), candidate.handle);
        let identity = capture::identity(candidate);
        self.profile
            .groups
            .suppressed
            .retain(|value| *value != identity);
        if let Some(tab) = self.profile.settings.workspace_mut(&workspace) {
            tab.layout_slot_count = tab.layout_slot_count.max(slot + 1);
        }
        self.changed();
        Ok(())
    }

    pub fn bind_saved_panel(&mut self, role: &str, live: &str) -> io::Result<()> {
        let panels = &self.profile.groups.panels;
        let pending = panels
            .iter()
            .position(|panel| panel.id == role)
            .filter(|_| !self.live.contains_key(role))
            .ok_or_else(|| io::Error::other("The saved window is no longer pending."))?;
        let current = panels
            .iter()
            .position(|panel| panel.id == live)
            .ok_or_else(|| io::Error::other("The selected window is no longer connected."))?;
        let handle = self
            .live
            .get(live)
            .copied()
            .filter(|handle| self.native_alive(*handle))
            .ok_or_else(|| io::Error::other("The selected window is no longer connected."))?;
        let workspace = panels[pending].workspace_id.clone();
        let preferred = panels[pending].order;
        let slot = self
            .available_slot(&workspace, Some(preferred))
            .or_else(|| {
                (panels[current].workspace_id == workspace).then_some(panels[current].order)
            })
            .ok_or_else(|| io::Error::other("The saved window's tab has no free slots."))?;
        let current = self.profile.groups.panels[current].clone();
        let target = &mut self.profile.groups.panels[pending];
        target.order = slot;
        target.handle = current.handle;
        target.process_id = current.process_id;
        target.process_start_ticks = current.process_start_ticks;
        target.last_seen_utc = now_utc_ticks();
        target.title = current.title;
        target.class_name = current.class_name;
        target.process_name = current.process_name;
        target.executable_path = current.executable_path;
        target.linked = current.linked;
        target.agent_id = current.agent_id;
        target.hook_sessions = current.hook_sessions;
        target.terminal_targets = current.terminal_targets;
        if target.project_directory.is_none() {
            target.project_directory = current.project_directory;
        }
        for conversation in current.agent_sessions {
            if !target.agent_sessions.contains(&conversation) {
                target.agent_sessions.push(conversation);
            }
        }
        self.profile.groups.panels.retain(|panel| panel.id != live);
        self.live.remove(live);
        self.live.insert(role.to_owned(), handle);
        if self.zoomed.as_deref() == Some(live) {
            self.zoomed = None;
        }
        self.set_active(&workspace, role.to_owned(), slot);
        self.changed();
        Ok(())
    }

    pub fn prune_closed(&mut self) -> bool {
        let dead: Vec<_> = self
            .live
            .iter()
            .filter(|(_, handle)| !self.native_alive(**handle))
            .map(|(panel, handle)| (panel.clone(), *handle))
            .collect();
        for (panel, handle) in &dead {
            let _ = self.host.release(*handle);
            self.linked.remove(handle);
            self.live.remove(panel);
            if self.zoomed.as_ref() == Some(panel) {
                self.zoomed = None;
            }
        }
        !dead.is_empty()
    }

    pub fn move_panel(&mut self, id: &str, workspace: &str) -> io::Result<()> {
        self.move_panels(&[id.to_owned()], workspace).map(|_| ())
    }

    pub fn swap_panels(&mut self, first: &str, second: &str) -> io::Result<()> {
        let workspace_id = self.profile.settings.selected_workspace.clone();
        if first != second
            && let Some(tab) = self.profile.settings.workspace_mut(&workspace_id)
            && tab.layout == "custom"
            && let Some(mut tree) = tab.split_area()
        {
            let a = tree
                .leaves()
                .find_map(|(path, leaf)| (leaf.panel_id.as_deref() == Some(first)).then_some(path));
            let b = tree.leaves().find_map(|(path, leaf)| {
                (leaf.panel_id.as_deref() == Some(second)).then_some(path)
            });
            if let Some((a, b)) = a.zip(b)
                && tree.swap(a, b)
            {
                tab.set_split_area(Some(&tree)).map_err(io::Error::other)?;
                self.changed();
                return Ok(());
            }
        }
        let first = self
            .profile
            .groups
            .panels
            .iter()
            .position(|panel| panel.id == first && panel.workspace_id == workspace_id);
        let second = self
            .profile
            .groups
            .panels
            .iter()
            .position(|panel| panel.id == second && panel.workspace_id == workspace_id);
        if let (Some(first), Some(second)) = (first, second) {
            let first_order = self.profile.groups.panels[first].order;
            self.profile.groups.panels[first].order = self.profile.groups.panels[second].order;
            self.profile.groups.panels[second].order = first_order;
            self.changed();
        }
        Ok(())
    }

    pub fn release(&mut self, id: &str) -> io::Result<()> {
        if let Some(&handle) = self.live.get(id) {
            self.unclaim(handle)?;
            self.live.remove(id);
            if let Some(index) = self
                .profile
                .groups
                .panels
                .iter()
                .position(|role| role.id == id)
            {
                self.suppress(index);
            }
        }
        self.profile.groups.panels.retain(|panel| panel.id != id);
        if self.zoomed.as_deref() == Some(id) {
            self.zoomed = None;
        }
        self.changed();
        Ok(())
    }

    fn unclaim(&mut self, handle: WindowHandle) -> io::Result<()> {
        if self.linked.remove(&handle).is_none() {
            self.host.release(handle)?;
        }
        Ok(())
    }

    fn suppress(&mut self, index: usize) {
        let panel = &self.profile.groups.panels[index];
        let identity = format!(
            "{}:{}:{}",
            panel.process_id, panel.process_start_ticks, panel.handle
        );
        let suppressed = &mut self.profile.groups.suppressed;
        if !suppressed.contains(&identity) {
            suppressed.push(identity);
        }
        if suppressed.len() > 1000 {
            suppressed.drain(..suppressed.len() - 1000);
        }
    }

    pub fn live_panels(&self) -> impl Iterator<Item = &SavedPanel> {
        self.profile
            .groups
            .panels
            .iter()
            .filter(|panel| panel.order < MAX_CAPACITY && self.live.contains_key(&panel.id))
    }

    pub fn panels(&self) -> Vec<&SavedPanel> {
        let workspace = &self.profile.settings.selected_workspace;
        let mut panes: Vec<_> = self
            .live_panels()
            .filter(|panel| &panel.workspace_id == workspace)
            .collect();
        panes.sort_by_key(|panel| panel.order);
        panes
    }
}

fn identify_panel(panel: &mut SavedPanel, candidate: &WindowCandidate) {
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
}

fn is_original_window(panel: &SavedPanel, handle: i64, pid: u32, start_ticks: i64) -> bool {
    panel.handle == handle
        && panel.process_id == pid
        && panel.process_start_ticks > 0
        && panel.process_start_ticks == start_ticks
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
