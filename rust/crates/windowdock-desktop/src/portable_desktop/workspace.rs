use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    io,
};

use windowdock_layout::{
    LayoutMetrics, LayoutMode, LayoutSettings, Rect as TileRect, Size, choose_layout_slot,
    plan_custom, plan_workspace, project_to_work_area,
};
use windowdock_platform::{Backend, Rect, Window, WindowId};
use windowdock_profile::{Profile, ProfileStore, SavedPanel, Workspace, new_id, now_utc_ticks};

const PLATFORM_KEY: &str = "PortableBackend";
const AREA_KEY: &str = "PortableArea";

pub(super) struct Session {
    pub store: ProfileStore,
    pub profile: Profile,
    pub backend: Option<Box<dyn Backend>>,
    pub available: Vec<Window>,
    pub linked: HashMap<String, Window>,
    pub generation: u64,
    moved: BTreeMap<WindowId, (String, bool)>,
}

impl Session {
    pub fn new(store: ProfileStore, profile: Profile, backend: Option<Box<dyn Backend>>) -> Self {
        Self {
            store,
            profile,
            backend,
            available: Vec::new(),
            linked: HashMap::new(),
            generation: 0,
            moved: BTreeMap::new(),
        }
    }

    pub fn save(&mut self) -> io::Result<()> {
        let now = now_utc_ticks();
        for panel in &mut self.profile.groups.panels {
            if self.linked.contains_key(&panel.id) {
                panel.last_seen_utc = now;
            }
        }
        self.store.save(&self.profile).map_err(io::Error::other)?;
        self.generation = self.generation.wrapping_add(1);
        Ok(())
    }

    pub fn refresh(&mut self) -> io::Result<()> {
        let backend = self.backend.as_mut().ok_or_else(no_backend)?;
        let name = backend.name();
        let mut available = backend.windows()?;
        available.retain(|window| window.process_id != Some(std::process::id()));
        available.sort_unstable_by(|a, b| a.title.cmp(&b.title).then(a.id.cmp(&b.id)));
        self.linked.retain(|_, prior| {
            if let Some(window) = available
                .iter()
                .find(|window| window.id == prior.id && window.process_id == prior.process_id)
            {
                prior.clone_from(window);
                true
            } else {
                false
            }
        });
        if self.profile.settings.restore_groups {
            self.match_saved(name, &available);
        }
        self.available = available;
        self.generation = self.generation.wrapping_add(1);
        Ok(())
    }

    fn match_saved(&mut self, backend: &str, windows: &[Window]) {
        let mut candidates = HashMap::new();
        let mut claims = HashMap::<WindowId, usize>::new();
        let claimed = self
            .linked
            .values()
            .map(|value| value.id)
            .collect::<HashSet<_>>();
        let mut paths = HashMap::new();
        for panel in self
            .profile
            .restorable_panels(now_utc_ticks())
            .filter(|panel| {
                panel
                    .extra
                    .get(PLATFORM_KEY)
                    .and_then(serde_json::Value::as_str)
                    == Some(backend)
                    && !self.linked.contains_key(&panel.id)
            })
        {
            let mut matching = windows.iter().filter(|window| {
                if claimed.contains(&window.id)
                    || panel.title.is_empty()
                    || panel.title != window.title
                {
                    return false;
                }
                let Some(pid) = window.process_id else {
                    return false;
                };
                let same_process = pid == panel.process_id
                    && panel.process_start_ticks > 0
                    && windowdock_agent::process_identity(pid)
                        .is_some_and(|identity| identity.start_ticks == panel.process_start_ticks);
                let same_executable = panel.executable_path.as_ref().is_some_and(|stored| {
                    paths.entry(pid).or_insert_with(|| executable(pid)).as_ref() == Some(stored)
                });
                same_process || same_executable
            });
            if let Some(window) = matching.next()
                && matching.next().is_none()
            {
                candidates.insert(panel.id.clone(), window);
                *claims.entry(window.id).or_default() += 1;
            }
        }
        for (panel, window) in candidates {
            if claims.get(&window.id) == Some(&1) {
                self.linked.insert(panel, window.clone());
            }
        }
    }

    pub fn add_selected(&mut self, ids: &BTreeSet<WindowId>) -> io::Result<()> {
        let name = self.backend.as_ref().ok_or_else(no_backend)?.name();
        let windows: Vec<_> = self
            .available
            .iter()
            .filter(|window| ids.contains(&window.id) && !self.is_linked(window.id))
            .cloned()
            .collect();
        let current = self.profile.settings.current().clone();
        let mut destination = current.id.clone();
        for window in windows {
            if self.members(&destination).count() >= current.capacity {
                let next_name = format!(
                    "{} · {}",
                    current.name,
                    self.profile.settings.workspaces.len() + 1
                );
                let next = self.profile.settings.new_workspace(next_name);
                next.capacity = current.capacity;
                next.layout.clone_from(&current.layout);
                next.overflow_for = Some(current.id.clone());
                destination.clone_from(&next.id);
            }
            let mut panel = SavedPanel {
                id: new_id(),
                workspace_id: destination.clone(),
                order: self.free_slot(&destination)?,
                ..SavedPanel::default()
            };
            record_window(name, &mut panel, &window);
            self.linked.insert(panel.id.clone(), window);
            self.profile.groups.panels.push(panel);
        }
        self.save()
    }

    pub fn attach_pending(&mut self, panel_id: &str, window_id: WindowId) -> io::Result<()> {
        if self.is_linked(window_id) || self.linked.contains_key(panel_id) {
            return Err(io::Error::other(
                "The window or saved role is already linked.",
            ));
        }
        let window = self
            .available
            .iter()
            .find(|window| window.id == window_id)
            .ok_or_else(window_closed)?
            .clone();
        let name = self.backend.as_ref().ok_or_else(no_backend)?.name();
        let panel = self
            .profile
            .groups
            .panels
            .iter_mut()
            .find(|panel| panel.id == panel_id)
            .ok_or_else(window_closed)?;
        record_window(name, panel, &window);
        self.linked.insert(panel_id.to_owned(), window);
        self.save()
    }

    pub fn is_linked(&self, id: WindowId) -> bool {
        self.linked.values().any(|window| window.id == id)
    }

    pub fn members<'a>(&'a self, workspace: &'a str) -> impl Iterator<Item = &'a SavedPanel> {
        self.profile
            .groups
            .panels
            .iter()
            .filter(move |panel| panel.workspace_id == workspace)
    }

    fn free_slot(&self, workspace: &str) -> io::Result<usize> {
        let occupied = self
            .members(workspace)
            .map(|panel| panel.order)
            .collect::<Vec<_>>();
        choose_layout_slot(&occupied, &[], None)
            .ok_or_else(|| io::Error::other("The workspace has no free position."))
    }

    pub fn move_panel(&mut self, panel: &str, destination: &str) -> io::Result<()> {
        let capacity = self
            .profile
            .settings
            .workspace(destination)
            .ok_or_else(|| io::Error::other("The destination tab no longer exists."))?
            .capacity;
        if self.members(destination).count() >= capacity {
            return Err(io::Error::other("The destination tab is full."));
        }
        let slot = self.free_slot(destination)?;
        if let Some(id) = self.linked.get(panel).map(|window| window.id) {
            self.restore(id)?;
        }
        if let Some(panel) = self
            .profile
            .groups
            .panels
            .iter_mut()
            .find(|saved| saved.id == panel)
        {
            panel.workspace_id = destination.to_owned();
            panel.order = slot;
        }
        self.save()
    }

    pub fn remove(&mut self, panel: &str) -> io::Result<()> {
        if let Some(id) = self.linked.get(panel).map(|window| window.id) {
            self.restore(id)?;
        }
        self.linked.remove(panel);
        self.profile.groups.panels.retain(|saved| saved.id != panel);
        self.save()
    }

    pub fn focus(&mut self, panel: &str) -> io::Result<()> {
        let id = self.linked.get(panel).ok_or_else(window_closed)?.id;
        self.backend.as_mut().ok_or_else(no_backend)?.focus(id)
    }

    pub fn capture_active(&mut self) -> io::Result<()> {
        self.refresh()?;
        let id = self
            .backend
            .as_mut()
            .ok_or_else(no_backend)?
            .focused()?
            .ok_or_else(window_closed)?;
        if !self.available.iter().any(|window| window.id == id) {
            return Err(window_closed());
        }
        self.add_selected(&BTreeSet::from([id]))
    }

    pub fn opacity(&mut self, panel: &str, percent: u8) -> io::Result<()> {
        let window = self.linked.get(panel).ok_or_else(window_closed)?;
        let id = window.id;
        if let std::collections::btree_map::Entry::Vacant(entry) = self.moved.entry(id) {
            entry.insert((self.profile.settings.selected_workspace.clone(), false));
        }
        let alpha = ((u16::from(percent.min(100)) * 255) / 100) as u8;
        self.backend
            .as_mut()
            .ok_or_else(no_backend)?
            .set_opacity(id, alpha)
    }

    pub fn area(&self) -> Rect {
        self.profile
            .settings
            .current()
            .extra
            .get(AREA_KEY)
            .and_then(|value| serde_json::from_value(value.clone()).ok())
            .unwrap_or(Rect {
                x: 26,
                y: 58,
                width: 1100,
                height: 660,
            })
    }

    pub fn apply(&mut self, area: Rect, dock: bool, zoom: Option<&str>) -> io::Result<()> {
        if !(200..=16_384).contains(&area.width) || !(180..=16_384).contains(&area.height) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Choose a usable layout area.",
            ));
        }
        let workspace = self.profile.settings.current().clone();
        let panels = self
            .members(&workspace.id)
            .filter_map(|panel| self.linked.get(&panel.id).map(|window| (panel, window.id)))
            .collect::<Vec<_>>();
        let moves = placements(&workspace, &panels, area, dock, zoom);
        let wanted = moves.iter().map(|(id, _)| *id).collect::<HashSet<_>>();
        let to_restore: Vec<_> = self
            .moved
            .iter()
            .filter(|(id, (tab, mode))| {
                !wanted.contains(id) || tab != &workspace.id || *mode != dock
            })
            .map(|(id, _)| *id)
            .collect();
        for id in to_restore {
            self.restore(id)?;
        }
        if !dock && let Some(backend) = &mut self.backend {
            backend.close_dock_host()?;
        }
        if moves.is_empty() {
            return Ok(());
        }
        let backend = self.backend.as_mut().ok_or_else(no_backend)?;
        let host = dock.then(|| backend.dock_host(area)).transpose()?;
        let mut first_error = None;
        for (id, rect) in moves {
            // A partial native failure may still require restoration.
            self.moved.insert(id, (workspace.id.clone(), dock));
            let outcome = if let Some(host) = host {
                backend.dock(id, host, rect)
            } else {
                backend.arrange(id, rect)
            };
            if let Err(error) = outcome {
                first_error.get_or_insert(error);
            }
        }
        if let Some(tab) = self.profile.settings.workspace_mut(&workspace.id) {
            tab.extra
                .insert(AREA_KEY.into(), serde_json::to_value(area)?);
        }
        self.save()?;
        first_error.map_or(Ok(()), Err)
    }

    fn restore(&mut self, id: WindowId) -> io::Result<()> {
        if !self.moved.contains_key(&id) {
            return Ok(());
        }
        match self.backend.as_mut().ok_or_else(no_backend)?.restore(id) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        self.moved.remove(&id);
        Ok(())
    }

    pub fn restore_all(&mut self) -> io::Result<()> {
        let mut first_error = None;
        for id in self.moved.keys().copied().collect::<Vec<_>>() {
            if let Err(error) = self.restore(id) {
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or_else(
            || {
                self.backend
                    .as_mut()
                    .map_or(Ok(()), |backend| backend.close_dock_host())
            },
            Err,
        )
    }
}

fn executable(pid: u32) -> Option<String> {
    windowdock_agent::process_executable(pid).map(|path| path.to_string_lossy().into_owned())
}

fn record_window(backend: &str, panel: &mut SavedPanel, window: &Window) {
    panel.title.clone_from(&window.title);
    panel.process_id = window.process_id.unwrap_or(0);
    panel.process_start_ticks = windowdock_agent::process_identity(panel.process_id)
        .map_or(0, |identity| identity.start_ticks);
    panel.executable_path = window.process_id.and_then(executable);
    panel.process_name = panel
        .executable_path
        .as_deref()
        .and_then(|path| std::path::Path::new(path).file_name()?.to_str())
        .unwrap_or(backend)
        .to_owned();
    panel.handle = i64::try_from(window.id.0).unwrap_or_default();
    panel.last_seen_utc = now_utc_ticks();
    panel.extra.insert(PLATFORM_KEY.into(), backend.into());
}

fn placements(
    workspace: &Workspace,
    panels: &[(&SavedPanel, WindowId)],
    area: Rect,
    dock: bool,
    zoom: Option<&str>,
) -> Vec<(WindowId, Rect)> {
    let mode = match workspace.layout.as_str() {
        "master" => LayoutMode::Master,
        "dual" => LayoutMode::Dual,
        "stack" => LayoutMode::Stack,
        "adaptive" => LayoutMode::Adaptive,
        "custom" => LayoutMode::Custom,
        _ => LayoutMode::Grid,
    };
    let metrics = LayoutMetrics::new(
        Size::new(area.width as i32, area.height as i32),
        Size::new(220, 120),
        8,
    );
    let bounds = TileRect::new(
        if dock { 0 } else { area.x },
        if dock { 0 } else { area.y },
        area.width as i32,
        area.height as i32,
    );
    let projection = |id, tile, extent| {
        project_to_work_area(tile, extent, bounds).map(|tile| {
            (
                id,
                Rect {
                    x: tile.x,
                    y: tile.y,
                    width: tile.width as u32,
                    height: tile.height as u32,
                },
            )
        })
    };
    if zoom.is_none()
        && mode == LayoutMode::Custom
        && let Some(split) = workspace.split_area()
        && let Some(plan) = plan_custom(&split, metrics)
    {
        return plan
            .tiles
            .iter()
            .filter_map(|tile| {
                let id = tile.panel_id?;
                let (_, window) = panels.iter().find(|(panel, _)| panel.id == id)?;
                projection(*window, tile.bounds, plan.extent)
            })
            .collect();
    }

    let settings = LayoutSettings {
        mode,
        columns: workspace.columns,
        master_ratio: workspace.master_ratio,
        primary_ratio: workspace.primary_ratio,
        dual_ratio: workspace.dual_ratio,
        column_weights: workspace.column_weights.clone(),
        row_weights: workspace.row_weights.clone(),
    };
    let slots: Vec<_> = panels.iter().map(|(panel, _)| panel.order).collect();
    let slot_for = |id: Option<&str>| {
        panels
            .iter()
            .find(|(panel, _)| Some(panel.id.as_str()) == id)
            .map(|(panel, _)| panel.order)
    };
    let plan = plan_workspace(
        metrics,
        &settings,
        &slots,
        workspace.layout_slot_count,
        slot_for(workspace.active_panel_id.as_deref()),
        slot_for(workspace.pinned_panel_id.as_deref()),
        slot_for(zoom),
    );
    plan.tiles
        .iter()
        .filter_map(|tile| {
            let (_, window) = panels.iter().find(|(panel, _)| panel.order == tile.slot)?;
            projection(*window, tile.bounds, plan.extent)
        })
        .collect()
}

fn no_backend() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotConnected,
        "No supported desktop backend is connected.",
    )
}

fn window_closed() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        "The window is no longer available.",
    )
}
