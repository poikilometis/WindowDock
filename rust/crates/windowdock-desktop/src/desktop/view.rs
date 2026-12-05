mod agent_ui;
mod appearance_ui;
mod capture_ui;
mod dialog_widgets;
mod display_ui;
mod divider;
mod gesture;
mod hooks_ui;
mod layout_ui;
mod profile_ui;
mod projects_ui;
mod services_ui;
mod task_ui;
mod terminal_ui;
mod update_ui;
mod workspace_actions;
pub(super) use agent_ui::HIGHLIGHT_TIMER;
use agent_ui::TerminalActivation;
pub(super) use appearance_ui::THEME_ACTION;
use appearance_ui::ThemePicker;
pub(super) use capture_ui::MAGNET_TIMER;
use capture_ui::Magnet;
pub(super) use display_ui::{DISPLAY_TIMER, PRESENTATION_EVENT};
use display_ui::{DisplayUi, NOTICE_OPEN, NOTICE_RETURN};
use divider::{ResizeDrag, layout_settings};
use gesture::{Destination as MoveDestination, DropZone, Gesture, Selection};
use projects_ui::ProjectsUi;
use services_ui::ServicesUi;
pub(super) use task_ui::TASK_EVENTS;
use task_ui::TaskUi;
use terminal_ui::TerminalUi;
use update_ui::{CHECK, CLOSE_NOTES, NOTES, UpdateUi};
pub(super) use update_ui::{UPDATE_ACTION, UpdateAction};

use std::{io, time::Instant};

use windowdock_l10n::Locale;
use windowdock_layout::{
    Divider, LayoutMetrics, LayoutMode, Rect, Size, plan_custom, plan_workspace,
};
use windowdock_windows::{Placement, Rect as ScreenRect, Wakefulness, WindowHandle};
use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Gdi::{ClientToScreen, DT_CENTER, HDC},
    UI::{
        Controls::DRAWITEMSTRUCT,
        WindowsAndMessaging::{GetClientRect, GetWindowRect, IsIconic, IsWindowVisible, IsZoomed},
    },
};

use super::{
    agent_card::AgentCard,
    agent_tray::Tray,
    agents::Agents,
    appearance::{Appearance, Theme},
    dialogs::rename_tab,
    hotkeys::Hotkeys,
    session::Session,
    ui::{Button, Font, Palette, draw_button_surface, fill, native_rect, popup, redraw, scaled},
    window_dpi,
};

const ADD: u16 = 1;
const COLLECT: u16 = 2;
const NEW_TAB: u16 = 3;
const WORKSPACES: u16 = 4;
const AGENTS: u16 = 5;
const FIRST_TAB: u16 = 100;
const FIRST_PANE: u16 = 1_000;
const FIRST_LINK: u16 = 2_000;
const FIRST_PANE_MENU: u16 = 3_000;
const MAX_TAB_BUTTONS: usize = 32;

const LAYOUTS: [(&str, &str); 6] = [
    ("MainWindowCommands.Grid", "grid"),
    ("MainWindowCommands.MainWindowOnTheLeft", "master"),
    ("MainWindowCommands.TwoMainWindowsOnTop", "dual"),
    ("Workflow.Stack", "stack"),
    ("Workflow.Adaptive", "adaptive"),
    ("CustomLayout.Custom", "custom"),
];

struct Pane {
    id: String,
    slot: usize,
    handle: WindowHandle,
    caption: String,
    header: Button,
    menu: Button,
    open_link: Option<Button>,
    outline: Option<Rect>,
}

#[derive(Clone, Copy)]
struct ClientPlacement {
    window: WindowHandle,
    bounds: Rect,
    clip: Rect,
}

impl ClientPlacement {
    fn on_screen(self, origin: POINT) -> Placement {
        let screen = |rect: Rect| ScreenRect {
            x: origin.x.saturating_add(rect.x),
            y: origin.y.saturating_add(rect.y),
            width: rect.width,
            height: rect.height,
        };
        Placement {
            window: self.window,
            bounds: screen(self.bounds),
            clip: (self.clip != self.bounds).then(|| screen(self.clip)),
        }
    }
}

pub(super) struct Desktop {
    pub session: Session,
    pub dpi: u32,
    pub restart_for_reset: bool,
    window: HWND,
    locale: Locale,
    palette: Palette,
    appearance: Appearance,
    appearance_flow: bool,
    appearance_timer: bool,
    preview_theme: Option<Theme>,
    theme_picker: Option<ThemePicker>,
    font: Font,
    toolbar: [Button; 5],
    tabs: Vec<(String, Button)>,
    panes: Vec<Pane>,
    client: Size,
    layout_dirty: bool,
    scroll: i32,
    scroll_limit: i32,
    scroll_workspace: String,
    horizontal_scroll: i32,
    horizontal_limit: i32,
    placements: Vec<ClientPlacement>,
    dividers: Vec<Divider>,
    divider_drag: Option<ResizeDrag>,
    gesture: Option<Gesture>,
    selection: Selection,
    empty_drop_zones: Vec<DropZone>,
    status: String,
    normal_bounds: Option<RECT>,
    agents: Option<Agents>,
    card: Option<AgentCard>,
    waiting_agents_only: bool,
    tray: Option<Tray>,
    highlight: Option<(String, Instant)>,
    terminal_activation: Option<TerminalActivation>,
    projects: ProjectsUi,
    terminal_ui: TerminalUi,
    services: ServicesUi,
    tasks: TaskUi,
    displays: DisplayUi,
    wakefulness: Wakefulness,
    hotkeys: Hotkeys,
    magnet: Magnet,
    update: UpdateUi,
}

impl Desktop {
    pub fn new(window: HWND, session: Session, locale: Locale) -> io::Result<Self> {
        let dpi = window_dpi(window);
        let palette = Palette::from_theme(&session.profile.settings.theme_id);
        let (agents, status) = match Agents::start(window, session.path()) {
            Ok(agents) => (Some(agents), String::new()),
            Err(error) => (
                None,
                format!("{} · {error}", locale.get("Workflow.AgentActivity")),
            ),
        };
        let tray = session
            .profile
            .settings
            .agent_notifications
            .then(|| Tray::new(window));
        let hotkeys = Hotkeys::new(window, session.profile.settings.shortcuts.as_ref());
        let mut magnet = Magnet::new(window);
        if let Err(error) = magnet.set(session.profile.settings.magnet) {
            eprintln!("WindowDock magnet: {error}");
        }
        let mut desktop = Self {
            session,
            dpi,
            restart_for_reset: false,
            window,
            locale,
            palette,
            appearance: Appearance::new(),
            appearance_flow: false,
            appearance_timer: false,
            preview_theme: None,
            theme_picker: None,
            font: Font::new(dpi),
            toolbar: [
                Button::create(window, ADD, locale.get("MainWindow.AddWindows"))?,
                Button::create(window, COLLECT, locale.get("MainWindow.CollectWindows"))?,
                Button::create(window, NEW_TAB, locale.get("WorkspaceSession.NewTab"))?,
                Button::create(
                    window,
                    WORKSPACES,
                    locale.get("MainWindowCommands.Workspaces"),
                )?,
                Button::create(window, AGENTS, locale.get("Workflow.AgentActivity"))?,
            ],
            tabs: Vec::new(),
            panes: Vec::new(),
            client: Size::default(),
            layout_dirty: true,
            scroll: 0,
            scroll_limit: 0,
            scroll_workspace: String::new(),
            horizontal_scroll: 0,
            horizontal_limit: 0,
            placements: Vec::new(),
            dividers: Vec::new(),
            divider_drag: None,
            gesture: None,
            selection: Selection::default(),
            empty_drop_zones: Vec::new(),
            status,
            normal_bounds: None,
            agents,
            card: None,
            waiting_agents_only: false,
            tray,
            highlight: None,
            terminal_activation: None,
            projects: ProjectsUi::default(),
            terminal_ui: TerminalUi::default(),
            services: ServicesUi::default(),
            tasks: TaskUi::default(),
            displays: DisplayUi::default(),
            wakefulness: Wakefulness::default(),
            hotkeys,
            magnet,
            update: UpdateUi::new(window, locale)?,
        };
        desktop.restore_update_notes();
        desktop.rebuild()?;
        Ok(desktop)
    }

    pub fn set_status(&mut self, status: String) {
        if self.status != status {
            self.status = status;
            self.layout_dirty = true;
            redraw(self.window);
        }
    }

    pub fn agent_card_window(&self) -> Option<HWND> {
        self.card.as_ref().map(AgentCard::hwnd)
    }

    pub fn agent_listener_ready(&self) -> bool {
        self.agents.is_some()
    }

    pub fn set_dpi(&mut self, dpi: u32) {
        self.cancel_gesture();
        self.dpi = dpi.max(96);
        self.card.take();
        self.update.hide_card();
        self.font = Font::new(self.dpi);
        self.layout_dirty = true;
    }

    pub fn rebuild(&mut self) -> io::Result<()> {
        self.cancel_gesture();
        self.reconcile_custom_layout()?;
        let current = &self.session.profile.settings.selected_workspace;
        let workspaces = &self.session.profile.settings.workspaces;
        let current_index = workspaces
            .iter()
            .position(|tab| &tab.id == current)
            .unwrap_or(0);
        let first = current_index.saturating_sub(MAX_TAB_BUTTONS - 1);
        let tabs = workspaces
            .iter()
            .skip(first)
            .take(MAX_TAB_BUTTONS)
            .enumerate()
            .map(|(index, tab)| {
                Ok((
                    tab.id.clone(),
                    Button::create(self.window, FIRST_TAB + index as u16, &tab.name)?,
                ))
            })
            .collect::<io::Result<_>>()?;
        let panes = self
            .session
            .panels()
            .into_iter()
            .enumerate()
            .map(|(index, panel)| {
                let caption = if panel.alias.is_empty() {
                    &panel.title
                } else {
                    &panel.alias
                };
                Ok(Pane {
                    id: panel.id.clone(),
                    slot: panel.order,
                    handle: self.session.live[&panel.id],
                    caption: caption.clone(),
                    header: Button::create(self.window, FIRST_PANE + index as u16, caption)?,
                    menu: Button::create(
                        self.window,
                        FIRST_PANE_MENU + index as u16,
                        self.locale.get("PanelCard.WindowActions"),
                    )?,
                    outline: None,
                    open_link: if panel.linked {
                        Some(Button::create(
                            self.window,
                            FIRST_LINK + index as u16,
                            self.locale.get("Compatibility.OpenLinked"),
                        )?)
                    } else {
                        None
                    },
                })
            })
            .collect::<io::Result<_>>()?;
        self.tabs = tabs;
        self.panes = panes;
        self.layout_dirty = true;
        self.refresh_appearance();
        self.apply_window_opacity();
        self.refresh_workspace_windows();
        self.refresh_agent_controls();
        Ok(())
    }

    pub fn sync(&mut self) {
        self.update_appearance_timer();
        let mut client = RECT::default();
        let mut origin = POINT::default();
        let mut bounds = RECT::default();
        // SAFETY: All pointers refer to writable local structures, and the HWND is our live host.
        let visible = unsafe {
            let visible = IsIconic(self.window) == 0 && IsWindowVisible(self.window) != 0;
            if visible && IsZoomed(self.window) == 0 && GetWindowRect(self.window, &mut bounds) != 0
            {
                self.normal_bounds = Some(bounds);
            }
            visible
                && GetClientRect(self.window, &mut client) != 0
                && ClientToScreen(self.window, &mut origin) != 0
        };
        if !visible {
            self.card.take();
            let _ = self.session.host.synchronize(false, &[]);
            return;
        }
        let size = Size::new(client.right, client.bottom);
        if self.client != size || self.layout_dirty {
            self.client = size;
            self.layout();
            self.layout_dirty = false;
            redraw(self.window);
        }
        let native: Vec<_> = self
            .placements
            .iter()
            .map(|placement| placement.on_screen(origin))
            .collect();
        if let Err(error) = self.session.host.synchronize(true, &native) {
            self.set_status(format!("Could not arrange a window. {error}"));
        }
        if let Some(card) = &self.card {
            card.position(self.toolbar[usize::from(AGENTS - ADD)].hwnd);
        }
        self.position_update_card();
    }

    fn layout(&mut self) {
        let margin = scaled(self.dpi, 6);
        let height = scaled(self.dpi, 27);
        let mut right = self.client.width - margin;
        let compact = self.update.enabled() && self.client.width < scaled(self.dpi, 735);
        let widths = if compact {
            [62, 86, 45, 70, 72]
        } else {
            [94, 115, 68, 96, 123]
        };
        for (index, (button, width)) in self.toolbar.iter_mut().zip(widths).enumerate().rev() {
            let width = scaled(self.dpi, width);
            let left = right - width;
            button.position((left >= 0).then_some(Rect::new(left, margin, width, height)));
            right = left - margin;
            if index == usize::from(COLLECT - ADD) && self.update.enabled() {
                let width = scaled(self.dpi, if compact { 67 } else { 82 });
                let left = right - width;
                self.update
                    .button
                    .position((left >= 0).then_some(Rect::new(left, margin, width, height)));
                right = left - margin;
            }
        }
        if let Some(page) = &mut self.update.notes {
            let width = scaled(self.dpi, 112);
            let close = scaled(self.dpi, 24);
            let left = (right - width - close).max(0);
            page.tab
                .position(Some(Rect::new(left, margin, width, height)));
            page.close
                .position(Some(Rect::new(left + width, margin, close, height)));
            right = left - margin;
        }
        let tab_width = scaled(self.dpi, 132);
        let available = (right - margin).max(0);
        let slots = ((available + margin) / (tab_width + margin)).max(1) as usize;
        let active = self
            .tabs
            .iter()
            .position(|(id, _)| id == &self.session.profile.settings.selected_workspace)
            .unwrap_or(0);
        let start = active.saturating_sub(slots - 1);
        for (index, (_, button)) in self.tabs.iter_mut().enumerate() {
            let position =
                (index >= start && index - start < slots && available >= scaled(self.dpi, 52))
                    .then(|| {
                        let width = tab_width.min(available);
                        Rect::new(
                            margin + (index - start) as i32 * (width + margin),
                            margin,
                            width,
                            height,
                        )
                    });
            button.position(position);
        }
        self.layout_panes();
    }

    fn layout_panes(&mut self) {
        self.dividers.clear();
        self.empty_drop_zones.clear();
        let current = &self.session.profile.settings.selected_workspace;
        if self.scroll_workspace != *current {
            self.scroll_workspace.clone_from(current);
            self.scroll = 0;
            self.horizontal_scroll = 0;
        }
        for pane in &mut self.panes {
            pane.outline = None;
        }
        let top = scaled(self.dpi, 39);
        let footer = if self.status.is_empty() {
            0
        } else {
            scaled(self.dpi, 26)
        };
        let viewport = Size::new(
            self.client.width.max(1),
            (self.client.height - top - footer).max(1),
        );
        if let Some(page) = &mut self.update.notes {
            let inset = scaled(self.dpi, 18);
            let bounds = Rect::new(
                inset,
                top + inset,
                (viewport.width - 2 * inset).max(1),
                (viewport.height - 2 * inset).max(1),
            );
            if page.position(&self.session.profile.settings.selected_workspace, bounds) {
                self.placements.clear();
                for pane in &mut self.panes {
                    pane.header.position(None);
                    pane.menu.position(None);
                    if let Some(button) = &mut pane.open_link {
                        button.position(None);
                    }
                }
                self.scroll_limit = 0;
                self.horizontal_limit = 0;
                self.show_detached_notice(false, bounds);
                return;
            }
        }
        let detached =
            self.workspace_is_detached(&self.session.profile.settings.selected_workspace);
        self.show_detached_notice(detached, Rect::new(0, top, viewport.width, viewport.height));
        if detached {
            self.placements.clear();
            for pane in &mut self.panes {
                pane.header.position(None);
                pane.menu.position(None);
                if let Some(button) = &mut pane.open_link {
                    button.position(None);
                }
            }
            self.scroll_limit = 0;
            self.horizontal_limit = 0;
            return;
        }
        let settings = &self.session.profile.settings;
        let metrics = LayoutMetrics::new(
            viewport,
            Size::new(
                scaled(self.dpi, settings.min_width),
                scaled(self.dpi, settings.min_height),
            ),
            scaled(self.dpi, 6),
        );
        let tab = self.session.profile.settings.current();
        let layout = layout_settings(tab);
        let slots = self.panes.iter().map(|pane| pane.slot).collect::<Vec<_>>();
        let slot_for = |id: Option<&str>| {
            self.panes
                .iter()
                .find(|pane| Some(pane.id.as_str()) == id)
                .map(|pane| pane.slot)
        };
        let zoomed = slot_for(self.session.zoomed.as_deref());
        let splits = (layout.mode == LayoutMode::Custom && zoomed.is_none())
            .then(|| tab.split_area())
            .flatten();
        let (extent, tiles, dividers) = if let Some(plan) = splits
            .as_ref()
            .and_then(|split| plan_custom(split, metrics))
        {
            self.empty_drop_zones.extend(
                plan.tiles
                    .iter()
                    .filter(|tile| tile.panel_id.is_none())
                    .map(|tile| DropZone {
                        destination: MoveDestination::Area(tile.path),
                        bounds: tile.bounds,
                    }),
            );
            (
                plan.extent,
                plan.tiles
                    .into_iter()
                    .filter_map(|tile| slot_for(tile.panel_id).map(|slot| (slot, tile.bounds)))
                    .collect::<Vec<_>>(),
                plan.dividers,
            )
        } else {
            let active = tab
                .stack_panel_id
                .as_deref()
                .or(tab.active_panel_id.as_deref());
            let plan = plan_workspace(
                metrics,
                &layout,
                &slots,
                tab.layout_slot_count,
                slot_for(active),
                slot_for(tab.pinned_panel_id.as_deref()),
                zoomed,
            );
            self.empty_drop_zones.extend(
                plan.tiles
                    .iter()
                    .filter(|tile| !slots.contains(&tile.slot))
                    .map(|tile| DropZone {
                        destination: MoveDestination::Slot(tile.slot),
                        bounds: tile.bounds,
                    }),
            );
            (
                plan.extent,
                plan.tiles
                    .into_iter()
                    .map(|tile| (tile.slot, tile.bounds))
                    .collect::<Vec<_>>(),
                plan.dividers,
            )
        };
        self.scroll_limit = extent.height.saturating_sub(viewport.height).max(0);
        self.scroll = self.scroll.min(self.scroll_limit);
        self.horizontal_limit = extent.width.saturating_sub(viewport.width).max(0);
        self.horizontal_scroll = self.horizontal_scroll.min(self.horizontal_limit);
        self.placements.clear();
        let header = scaled(self.dpi, 25);
        let edge = scaled(self.dpi, 2);
        let clip = Rect::new(0, top, viewport.width, viewport.height);
        self.empty_drop_zones.retain_mut(|zone| {
            zone.bounds.x -= self.horizontal_scroll;
            zone.bounds.y += top - self.scroll;
            if let Some(visible) = zone.bounds.intersection(clip) {
                zone.bounds = visible;
                true
            } else {
                false
            }
        });
        self.dividers
            .extend(dividers.into_iter().filter_map(|mut divider| {
                divider.bounds.x -= self.horizontal_scroll;
                divider.bounds.y += top - self.scroll;
                divider.bounds = divider.bounds.intersection(clip)?;
                Some(divider)
            }));
        for pane in &mut self.panes {
            let Some((_, tile)) = tiles.iter().find(|(slot, _)| *slot == pane.slot) else {
                pane.header.position(None);
                pane.menu.position(None);
                if let Some(button) = &mut pane.open_link {
                    button.position(None);
                }
                continue;
            };
            let tile_x = tile.x - self.horizontal_scroll;
            let tile_y = top + tile.y - self.scroll;
            let outer = Rect::new(tile_x, tile_y, tile.width, tile.height);
            pane.outline = outer.intersection(clip);
            let inner = Rect::new(
                tile_x + edge,
                tile_y + edge,
                tile.width - 2 * edge,
                tile.height - 2 * edge,
            );
            let menu = scaled(self.dpi, 31).min(inner.width / 2);
            pane.header.position(
                Rect::new(inner.x, inner.y, inner.width - menu, header).intersection(clip),
            );
            pane.menu.position(
                Rect::new(inner.right() - menu, inner.y, menu, header).intersection(clip),
            );
            let content = Rect::new(
                inner.x,
                inner.y + header,
                inner.width,
                inner.height.saturating_sub(header),
            );
            if let Some(button) = &mut pane.open_link {
                let width = scaled(self.dpi, 190).min(content.width);
                let height = scaled(self.dpi, 32).min(content.height);
                let center = Rect::new(
                    content.x + (content.width - width) / 2,
                    content.y + (content.height - height) / 2,
                    width,
                    height,
                );
                button.position(center.intersection(clip));
            } else if let Some(clip) = content.intersection(clip) {
                self.placements.push(ClientPlacement {
                    window: pane.handle,
                    bounds: content,
                    clip,
                });
            }
        }
    }

    pub fn scroll(&mut self, delta: i32, horizontal: bool) -> bool {
        let (position, limit, direction) = if horizontal {
            (&mut self.horizontal_scroll, self.horizontal_limit, 1)
        } else {
            (&mut self.scroll, self.scroll_limit, -1)
        };
        if limit == 0 {
            return false;
        }
        let amount = delta * scaled(self.dpi, 72) / 120;
        let target = (*position + direction * amount).clamp(0, limit);
        if target != *position {
            *position = target;
            self.layout_dirty = true;
            self.sync();
        }
        true
    }

    pub fn tick(&mut self) {
        if self.session.prune_closed() {
            if let Some(agents) = &mut self.agents {
                agents.prune_closed(&self.session);
            }
            self.update_controls();
        } else if self.layout_dirty {
            self.sync();
        }
        self.record_display_geometry();
        if let Err(error) = self.session.save() {
            self.set_status(format!("Could not save your workspace. {error}"));
        }
        self.update_agent_events();
        self.poll_projects();
        self.poll_tasks();
        if self.poll_capture() {
            self.update_controls();
        }
        self.poll_services();
        self.poll_workspace_windows();
        self.update_sleep_request();
        self.poll_updates();
    }

    pub fn save_and_close(&mut self) -> io::Result<()> {
        self.cancel_gesture();
        self.end_divider_resize(true);
        if let Some(agents) = &mut self.agents {
            agents.flush();
        }
        self.record_display_geometry();
        let maximized = self.last_visible_maximized();
        let settings = &mut self.session.profile.settings;
        if let Some(bounds) = self.normal_bounds {
            settings.window_x = bounds.left;
            settings.window_y = bounds.top;
            settings.window_width = bounds.right - bounds.left;
            settings.window_height = bounds.bottom - bounds.top;
        }
        settings.maximized = maximized;
        self.session.changed();
        self.session.save()?;
        self.session.host.release_all()
    }

    fn update_controls(&mut self) {
        if let Err(error) = self.rebuild() {
            self.set_status(format!("Could not update the controls. {error}"));
        }
        self.sync();
    }

    pub fn paint(&mut self, dc: HDC, _area: &RECT) {
        self.appearance
            .paint(dc, Rect::new(0, 0, self.client.width, self.client.height));
        let chrome = scaled(self.dpi, 39);
        self.paint_toolbar(dc, Rect::new(0, 0, self.client.width, chrome));
        fill(
            dc,
            &native_rect(Rect::new(0, chrome - 1, self.client.width, 1)),
            self.palette.border,
        );
        let detached =
            self.workspace_is_detached(&self.session.profile.settings.selected_workspace);
        if let Some((id, start)) = &self.highlight
            && let Some(bounds) = self
                .panes
                .iter()
                .find(|pane| &pane.id == id)
                .and_then(|pane| pane.outline)
        {
            self.appearance.notification(
                dc,
                bounds,
                scaled(self.dpi, 2),
                start.elapsed().as_secs_f32(),
            );
        }
        self.draw_drag_indicators(dc);
        if (self.panes.is_empty() || detached)
            && !self.update.notes.as_ref().is_some_and(|notes| notes.active)
        {
            let pending = self
                .session
                .profile
                .groups
                .panels
                .iter()
                .filter(|panel| {
                    panel.workspace_id == self.session.profile.settings.selected_workspace
                })
                .count();
            let text = if detached {
                self.locale.get("Presentation.SeparateWindow").to_owned()
            } else if pending == 0 {
                self.locale.get("MainWindow.AddWindowsToThisTab").to_owned()
            } else {
                self.locale
                    .get("MainWindowCommands.PendingWindows")
                    .replace("{0}", &pending.to_string())
            };
            let y = chrome + (self.client.height - chrome).max(0) / 2 - scaled(self.dpi, 18);
            self.font.text(
                dc,
                &text,
                native_rect(Rect::new(
                    12,
                    y,
                    (self.client.width - 24).max(0),
                    scaled(self.dpi, 36),
                )),
                self.palette.secondary,
                DT_CENTER,
            );
        }
        if !self.status.is_empty() {
            let height = scaled(self.dpi, 26);
            let y = self.client.height - height;
            fill(
                dc,
                &native_rect(Rect::new(0, y, self.client.width, height)),
                self.palette.chrome,
            );
            self.font.text(
                dc,
                &self.status,
                native_rect(Rect::new(
                    scaled(self.dpi, 8),
                    y,
                    (self.client.width - 16).max(0),
                    height,
                )),
                self.palette.secondary,
                0,
            );
        }
    }

    pub fn paint_button(&self, item: &DRAWITEMSTRUCT) {
        let selected_tab = self.session.profile.settings.current();
        let button = match item.CtlID as u16 {
            id @ (NOTICE_OPEN | NOTICE_RETURN) => self
                .detached_notice_button(id)
                .map(|button| (button, false, self.palette)),
            id @ ADD..=AGENTS => self
                .toolbar
                .get(usize::from(id - ADD))
                .map(|button| (button, id == AGENTS && self.card.is_some(), self.palette)),
            CHECK => Some((&self.update.button, false, self.palette)),
            NOTES | CLOSE_NOTES => self.update.notes.as_ref().map(|notes| {
                (
                    if item.CtlID as u16 == NOTES {
                        &notes.tab
                    } else {
                        &notes.close
                    },
                    item.CtlID as u16 == NOTES && notes.active,
                    self.palette,
                )
            }),
            id if id >= FIRST_PANE_MENU => {
                self.panes
                    .get(usize::from(id - FIRST_PANE_MENU))
                    .map(|pane| {
                        (
                            &pane.menu,
                            self.selection.contains(&pane.id),
                            self.highlight_palette(&pane.id),
                        )
                    })
            }
            id if id >= FIRST_LINK => self
                .panes
                .get(usize::from(id - FIRST_LINK))
                .and_then(|pane| pane.open_link.as_ref())
                .map(|button| (button, false, self.palette)),
            id if id >= FIRST_PANE => self.panes.get(usize::from(id - FIRST_PANE)).map(|pane| {
                (
                    &pane.header,
                    selected_tab.active_panel_id.as_ref() == Some(&pane.id)
                        || self.selection.contains(&pane.id),
                    self.highlight_palette(&pane.id),
                )
            }),
            id if id >= FIRST_TAB => {
                self.tabs
                    .get(usize::from(id - FIRST_TAB))
                    .map(|(tab, button)| {
                        let mut palette = self.drag_tab_palette(tab);
                        if self.workspace_needs_attention(tab) {
                            palette.border = palette.focus;
                        }
                        (
                            button,
                            &selected_tab.id == tab
                                && !self.update.notes.as_ref().is_some_and(|notes| notes.active),
                            palette,
                        )
                    })
            }
            _ => None,
        };
        if let Some((button, selected, palette)) = button {
            let style = self.paint_button_style(item.CtlID as u16);
            let palette = self.title_palette(palette, style.as_ref());
            let label = if item.CtlID as u16 >= FIRST_PANE_MENU {
                "…"
            } else {
                &button.label
            };
            draw_button_surface(
                item,
                label,
                &self.font,
                palette,
                selected,
                self.dpi,
                |dc, bounds| {
                    self.paint_styled_button(dc, bounds, style.as_ref(), palette, selected);
                },
            );
        }
    }

    pub fn command(&mut self, id: u16, anchor: HWND) {
        self.cancel_gesture();
        let result = match id {
            NOTICE_OPEN => {
                let id = self.session.profile.settings.selected_workspace.clone();
                self.open_detached_workspace(&id, None);
                Ok(false)
            }
            NOTICE_RETURN => {
                let id = self.session.profile.settings.selected_workspace.clone();
                self.return_workspace(&id)
            }
            ADD => self.pick_window(anchor),
            COLLECT => self.collect_windows(),
            NEW_TAB => {
                let frame = self
                    .session
                    .checkpoint(self.locale.get("WorkspaceSession.NewTab"));
                self.session.add_tab();
                self.session.record(frame);
                self.scroll = 0;
                Ok(true)
            }
            WORKSPACES => self.workspace_menu(anchor),
            AGENTS => self.toggle_agent_card(anchor),
            CHECK => self.check_updates(true),
            NOTES => {
                if let Some(notes) = &mut self.update.notes {
                    notes
                        .anchor_workspace
                        .clone_from(&self.session.profile.settings.selected_workspace);
                    notes.active = true;
                }
                Ok(true)
            }
            CLOSE_NOTES => {
                self.update.notes.take();
                Ok(true)
            }
            id if id >= FIRST_PANE_MENU => {
                match self.panes.get(usize::from(id - FIRST_PANE_MENU)) {
                    Some(pane) => self.panel_menu(anchor, pane.id.clone(), pane.handle),
                    None => Ok(false),
                }
            }
            id if id >= FIRST_LINK => {
                if let Some(pane) = self.panes.get(usize::from(id - FIRST_LINK)) {
                    self.activate_window(&pane.id.clone())
                } else {
                    Ok(false)
                }
            }
            id if id >= FIRST_PANE => match self.panes.get(usize::from(id - FIRST_PANE)) {
                Some(pane) => self.panel_menu(anchor, pane.id.clone(), pane.handle),
                None => Ok(false),
            },
            id if id >= FIRST_TAB => {
                if let Some((workspace, _)) = self.tabs.get(usize::from(id - FIRST_TAB)) {
                    let was_notes = self
                        .update
                        .notes
                        .as_mut()
                        .is_some_and(|notes| std::mem::take(&mut notes.active));
                    if workspace == &self.session.profile.settings.selected_workspace && !was_notes
                    {
                        return;
                    }
                    self.session.select(workspace);
                    self.scroll = 0;
                    Ok(true)
                } else {
                    Ok(false)
                }
            }
            _ => Ok(false),
        };
        match result {
            Ok(true) => self.update_controls(),
            Ok(false) => {
                if self.layout_dirty {
                    self.sync();
                }
            }
            Err(error) => {
                self.set_status(error.to_string());
                self.update_controls();
            }
        }
    }

    fn workspace_menu(&mut self, anchor: HWND) -> io::Result<bool> {
        let settings = &self.session.profile.settings;
        let current = settings.current();
        let tabs = settings
            .workspaces
            .iter()
            .map(|tab| (tab.name.clone(), tab.id != current.id));
        let layout = LAYOUTS.iter().map(|(label, name)| {
            (
                format!(
                    "{} · {}",
                    self.locale.get("MainWindowCommands.Layout"),
                    self.locale.get(label)
                ),
                *name != "custom" || current.custom_layout.is_some(),
            )
        });
        let actions = [
            (
                self.locale
                    .get("MainWindowCommands.RestoreAvailableWindows")
                    .to_owned(),
                true,
            ),
            (
                self.locale
                    .get("MainWindowCommands.RenameCurrentTab")
                    .to_owned(),
                true,
            ),
            (
                format!(
                    "{}{}",
                    if settings.agent_notifications {
                        "✓ "
                    } else {
                        ""
                    },
                    self.locale.get("Workflow.AgentNotifications")
                ),
                self.agents.is_some(),
            ),
            (
                format!(
                    "{}{}",
                    if settings.notify_on_completion {
                        "✓ "
                    } else {
                        ""
                    },
                    self.locale.get("Workflow.NotifyOnCompletion")
                ),
                settings.agent_notifications,
            ),
            (
                self.locale.get("MainWindowCommands.Projects").to_owned(),
                true,
            ),
            (
                self.locale
                    .get("MainWindowCommands.PendingWindows")
                    .replace(
                        "{0}",
                        &self
                            .session
                            .profile
                            .groups
                            .panels
                            .iter()
                            .filter(|role| !self.session.live.contains_key(&role.id))
                            .count()
                            .to_string(),
                    ),
                true,
            ),
            (self.locale.get("Recovery.TerminalLayout").to_owned(), true),
            (
                self.locale
                    .get("MainWindowCommands.AgentIntegrations")
                    .to_owned(),
                true,
            ),
            (self.locale.get("Power.PreventSleep").to_owned(), true),
            (self.locale.get("AgentServices.Title").to_owned(), true),
            (
                self.locale.get("MainWindowCommands.Appearance").to_owned(),
                true,
            ),
            (
                self.locale
                    .get("MainWindowCommands.Selection")
                    .replace("{0}", &self.selected_panels(None).len().to_string()),
                !self.panes.is_empty() || !self.selected_panels(None).is_empty(),
            ),
            (
                format!(
                    "{}{}",
                    if settings.hover_scroll { "✓ " } else { "" },
                    self.locale.get("MainWindowCommands.ScrollOnHover")
                ),
                true,
            ),
            (
                format!(
                    "{}{}",
                    if settings.restore_groups { "✓ " } else { "" },
                    self.locale.get("MainWindowCommands.RestoreOnStartup")
                ),
                true,
            ),
        ];
        let action_count = actions.len();
        let labels = tabs
            .chain(actions)
            .chain(layout)
            .chain([
                (self.locale.get("Snapshots.Menu").to_owned(), true),
                (self.locale.get("ProfileReset.Title").to_owned(), true),
            ])
            .chain(self.layout_actions())
            .chain(self.capture_actions())
            .chain(self.display_actions());
        let Some(index) = popup(self.window, anchor, labels) else {
            return Ok(false);
        };
        if let Some(tab) = settings.workspaces.get(index) {
            let id = tab.id.clone();
            self.session.select(&id);
            self.scroll = 0;
            return Ok(true);
        }
        let action = index - settings.workspaces.len();
        if action == 0 {
            return self.restore_available_windows();
        }
        if action == 1 {
            return self.rename_workspace(self.window, &current.id.clone());
        }
        if action == 2 || action == 3 {
            let settings = &mut self.session.profile.settings;
            if action == 2 {
                settings.agent_notifications = !settings.agent_notifications;
            } else {
                settings.notify_on_completion = !settings.notify_on_completion;
            }
            self.session.changed();
            self.configure_tray();
            return Ok(false);
        }
        if action == 4 {
            return self.project_menu(anchor);
        }
        if action == 5 {
            return self.pending_menu(anchor);
        }
        if action == 6 {
            return self.open_terminal_layout_editor();
        }
        if action == 7 {
            return self.hook_setup_menu(anchor);
        }
        if action == 8 {
            return self.sleep_menu(anchor);
        }
        if action == 9 {
            return self.services_menu(anchor);
        }
        if action == 10 {
            return self.appearance_menu(anchor);
        }
        if action == 11 {
            return self.selection_menu(anchor);
        }
        if action == 12 {
            return self.set_hover_scroll(!settings.hover_scroll);
        }
        if action == 13 {
            return self.set_restore_on_startup(!settings.restore_groups);
        }
        let index = action - action_count;
        if index == LAYOUTS.len() {
            return self.profile_menu(anchor);
        }
        if index == LAYOUTS.len() + 1 {
            return self.reset_profile();
        }
        if let Some(extra) = index.checked_sub(LAYOUTS.len() + 2) {
            if extra < layout_ui::LAYOUT_ACTIONS.len() {
                return self.run_layout_action(anchor, extra);
            }
            let extra = extra - layout_ui::LAYOUT_ACTIONS.len();
            if extra < capture_ui::ACTIONS.len() {
                return self.run_capture_action(extra);
            }
            return self.run_display_action(extra - capture_ui::ACTIONS.len(), anchor);
        }
        if let Some((_, name)) = LAYOUTS.get(index) {
            let id = current.id.clone();
            let frame = self
                .session
                .checkpoint(self.locale.get("WorkspaceSession.LayoutProportions"));
            if let Some(tab) = self.session.profile.settings.workspace_mut(&id) {
                tab.layout = (*name).to_owned();
                self.session.zoomed = None;
                self.session.changed();
                self.session.record(frame);
                self.scroll = 0;
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn sleep_menu(&mut self, anchor: HWND) -> io::Result<bool> {
        let modes = [
            (None, "Power.Off"),
            (Some("open"), "Power.WhileOpen"),
            (Some("agents"), "Power.WhileAgentsWork"),
            (Some("docked"), "Power.WhileDocked"),
        ];
        let current = self.session.profile.settings.sleep_mode.as_deref();
        let choices = modes.into_iter().map(|(value, key)| {
            let check = if current == value { "✓ " } else { "" };
            (format!("{check}{}", self.locale.get(key)), true)
        });
        if let Some(index) = popup(self.window, anchor, choices) {
            self.session.profile.settings.sleep_mode = modes[index].0.map(str::to_owned);
            self.session.changed();
            self.update_sleep_request();
        }
        Ok(false)
    }

    fn update_sleep_request(&mut self) {
        let awake = match self.session.profile.settings.sleep_mode.as_deref() {
            Some("open") => true,
            Some("agents") => self.agents.as_ref().is_some_and(|agents| {
                agents
                    .activity
                    .has_working_hook_session(&super::agents::identities(&self.session))
            }),
            Some("docked") => self
                .session
                .live
                .values()
                .any(|handle| self.session.host.is_alive(*handle)),
            _ => false,
        };
        if let Err(error) = self.wakefulness.set(awake) {
            self.set_status(error.to_string());
        }
    }

    pub(in crate::desktop) fn context_panel(&mut self, anchor: HWND) -> bool {
        let Some(index) = self
            .panes
            .iter()
            .position(|pane| pane.header.hwnd == anchor || pane.menu.hwnd == anchor)
        else {
            return false;
        };
        self.command(FIRST_PANE_MENU + index as u16, anchor);
        true
    }

    fn panel_menu(&mut self, anchor: HWND, id: String, handle: WindowHandle) -> io::Result<bool> {
        let zoomed = self.session.zoomed.as_ref() == Some(&id);
        let linked = self.session.linked.contains_key(&handle);
        let selected = self.selected_panels(Some(&id));
        let actions = [
            (
                self.locale.get(if linked {
                    "Compatibility.OpenLinked"
                } else {
                    "MainWindowCommands.SelectPanel"
                }),
                true,
            ),
            (
                self.locale.get(if zoomed {
                    "MainWindowCommands.ReturnToGrid"
                } else {
                    "MainWindowCommands.Zoom"
                }),
                true,
            ),
            (self.locale.get("MainWindowCommands.MoveToTab"), true),
            (
                self.locale.get("PanelDragPreview.SwapPanels"),
                self.panes.len() > 1,
            ),
            (
                self.locale.get(if selected.len() > 1 {
                    "MainWindowCommands.UndockSelected"
                } else {
                    "MainWindowCommands.Undock"
                }),
                true,
            ),
            (self.locale.get("ForegroundCapture.Link"), !linked),
            (self.locale.get("Workflow.RuleFromWindow"), true),
            (self.locale.get("Workflow.ExcludeWindow"), true),
            (self.locale.get("CustomLayout.Split"), true),
            (self.locale.get("Surface.Colors"), true),
            (
                self.locale.get("Workflow.LinkProjectRole"),
                !self.session.profile.settings.projects.is_empty(),
            ),
            (self.locale.get("Recovery.Shortcut"), true),
        ];
        let panel_commands = [
            (
                self.locale.get("MainWindowCommands.Rename").to_owned(),
                true,
            ),
            (
                self.locale
                    .get("MainWindowCommands.ClearAttention")
                    .to_owned(),
                self.panel_needs_attention(&id),
            ),
            (
                format!(
                    "{}{}",
                    if self.panel_is_pinned(&id) {
                        "✓ "
                    } else {
                        ""
                    },
                    self.locale.get("Workflow.PinPanel")
                ),
                true,
            ),
        ];
        let terminal_start = actions.len() + panel_commands.len();
        let options = actions
            .into_iter()
            .map(|(label, enabled)| (label.to_owned(), enabled))
            .chain(panel_commands)
            .chain(self.terminal_panel_entries(&id));
        match popup(self.window, anchor, options) {
            Some(0) => self.activate_window(&id),
            Some(1) => {
                self.session.zoomed = (!zoomed).then_some(id);
                self.scroll = 0;
                Ok(true)
            }
            Some(2) => self.move_menu(anchor, &selected),
            Some(3) => self.swap_menu(anchor, &id),
            Some(4) => self.release_selection(&selected),
            Some(5) => {
                let frame = self
                    .session
                    .checkpoint(self.locale.get("Compatibility.LinkWindow"));
                self.session.keep_external(&id)?;
                self.session.record(frame);
                Ok(true)
            }
            Some(6) => self.rule_from_panel(&id, false),
            Some(7) => self.rule_from_panel(&id, true),
            Some(8) => self.split_panel_area(anchor, &id),
            Some(9) => self.edit_panel_surface(&id),
            Some(10) => self.link_project_role(anchor, &id),
            Some(11) => self.panel_recovery_shortcut(&id),
            Some(12) => self.rename_panel(self.window, &id),
            Some(13) => {
                self.clear_panel_attention(&id);
                Ok(false)
            }
            Some(14) => self.toggle_pinned_panel(&id),
            Some(index) if index >= terminal_start => {
                self.run_terminal_panel_entry(anchor, &id, index - terminal_start)
            }
            _ => Ok(false),
        }
    }

    fn selection_menu(&mut self, anchor: HWND) -> io::Result<bool> {
        let ids = self.selected_panels(None);
        let entries = [
            ("MainWindowCommands.SelectAllPanels", !self.panes.is_empty()),
            ("MainWindowCommands.ClearSelection", !ids.is_empty()),
            ("MainWindowCommands.MoveToTab", !ids.is_empty()),
            ("MainWindowCommands.UndockSelected", !ids.is_empty()),
        ]
        .map(|(key, enabled)| (self.locale.get(key).to_owned(), enabled));
        match popup(self.window, anchor, entries) {
            Some(0) => {
                self.select_all_panels();
                Ok(false)
            }
            Some(1) => {
                self.clear_panel_selection();
                Ok(false)
            }
            Some(2) => self.move_menu(anchor, &ids),
            Some(3) => self.release_selection(&ids),
            _ => Ok(false),
        }
    }

    fn release_selection(&mut self, ids: &[String]) -> io::Result<bool> {
        let frame = self
            .session
            .checkpoint(self.locale.get("WorkspaceSession.UndockWindows"));
        let mut released = false;
        for id in ids {
            if let Err(error) = self.session.release(id) {
                if released {
                    self.session.record(frame);
                }
                return Err(error);
            }
            released = true;
        }
        if released {
            self.session.record(frame);
            self.set_status(String::new());
        }
        Ok(released)
    }

    fn move_menu(&mut self, anchor: HWND, ids: &[String]) -> io::Result<bool> {
        let settings = &self.session.profile.settings;
        let tabs: Vec<_> = settings
            .workspaces
            .iter()
            .filter(|tab| tab.id != settings.selected_workspace)
            .collect();
        let capacity = settings.current().capacity;
        let choices = tabs
            .iter()
            .map(|tab| (tab.name.clone(), self.session.can_move_panels(ids, &tab.id)))
            .chain([(
                self.locale
                    .get("MainWindowCommands.MoveToNewTab")
                    .to_owned(),
                !ids.is_empty() && ids.len() <= capacity,
            )]);
        if let Some(index) = popup(self.window, anchor, choices) {
            let frame = self
                .session
                .checkpoint(self.locale.get("WorkspaceSession.MoveWindows"));
            let (target, created) = if let Some(tab) = tabs.get(index) {
                (tab.id.clone(), false)
            } else {
                let Some(name) = rename_tab(
                    self.window,
                    self.locale.get("MainWindowCommands.MoveToNewTab"),
                    self.locale.get("WorkspaceSession.TabName"),
                    "",
                    self.locale.get("BackgroundWindow.Save"),
                    self.locale.get("EditorWindow.Cancel"),
                )?
                else {
                    return Ok(false);
                };
                let tab = self.session.profile.settings.new_workspace(name);
                tab.capacity = capacity;
                (tab.id.clone(), true)
            };
            let moved = self.move_selected(ids, &target);
            if matches!(moved, Ok(true)) {
                self.session.record(frame);
            } else if created {
                self.session
                    .profile
                    .settings
                    .workspaces
                    .retain(|tab| tab.id != target);
            }
            return moved;
        }
        Ok(false)
    }

    fn swap_menu(&mut self, anchor: HWND, id: &str) -> io::Result<bool> {
        let panes: Vec<_> = self.panes.iter().filter(|pane| pane.id != id).collect();
        let choices = panes.iter().map(|pane| (pane.header.label.clone(), true));
        if let Some(index) = popup(self.window, anchor, choices) {
            let frame = self
                .session
                .checkpoint(self.locale.get("WorkspaceSession.PanelOrder"));
            self.session.swap_panels(id, &panes[index].id)?;
            self.session.record(frame);
            return Ok(true);
        }
        Ok(false)
    }
}
