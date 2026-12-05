use std::{collections::HashMap, io};

use windowdock_l10n::Locale;
use windowdock_layout::Rect;
use windowdock_profile::SurfaceStyle;
use windowdock_windows::{
    Monitor, WindowHandle, current_desktop_for, monitors, move_host_to_desktop,
    window_on_current_desktop,
};
use windows_sys::Win32::{Foundation::HWND, UI::WindowsAndMessaging::GetDlgItem};

use super::{
    super::Desktop,
    display_label,
    topology::main_monitor,
    workspace_host::{self, HOST_EVENT, Panel, WorkspaceHost},
};
use crate::desktop::{
    agents::status_key,
    appearance::Theme,
    ui::{Button, popup, scaled},
};

pub(in crate::desktop) const PRESENTATION_EVENT: u32 = HOST_EVENT;
pub(in crate::desktop::view) const NOTICE_OPEN: u16 = 21;
pub(in crate::desktop::view) const NOTICE_RETURN: u16 = 22;

#[derive(Default)]
pub(super) struct Presentations {
    started: bool,
    pub(super) displays: Vec<Monitor>,
    hosts: HashMap<String, WorkspaceHost>,
    retry: bool,
    notice: Option<Notice>,
}

struct Notice {
    open: Button,
    return_tab: Button,
}

impl Desktop {
    pub(in crate::desktop) fn start_workspace_windows(&mut self) {
        self.displays.presentations.started = true;
        self.refresh_workspace_windows();
    }

    pub(in crate::desktop::view) fn refresh_workspace_windows(&mut self) {
        let state = &mut self.displays.presentations;
        if !state.started {
            return;
        }
        let fallback = main_monitor(&state.displays, self.window);
        let targets = self
            .session
            .profile
            .settings
            .workspaces
            .iter()
            .filter_map(|tab| {
                let display = match tab.presentation_display.as_deref() {
                    Some(device) if !device.is_empty() => state
                        .displays
                        .iter()
                        .find(|monitor| monitor.matches_layout_key(device, &state.displays)),
                    _ if tab
                        .virtual_desktop
                        .as_ref()
                        .is_some_and(|binding| !binding.is_empty()) =>
                    {
                        fallback
                    }
                    _ => None,
                }?;
                Some((tab.id.clone(), display.clone()))
            })
            .collect::<HashMap<_, _>>();

        let mut error = None;
        let mut retry = false;
        state.hosts.retain(|id, host| {
            if targets.contains_key(id) {
                return true;
            }
            if self
                .session
                .host
                .release_workspace_host(host.handle())
                .is_ok()
            {
                false
            } else {
                error = Some("Presentation.WaitForWindows");
                retry = true;
                true
            }
        });

        let settings = &self.session.profile.settings;
        let theme = self
            .preview_theme
            .unwrap_or_else(|| Theme::from_id(&settings.theme_id));
        for (id, display) in targets {
            let Some(tab) = settings.workspace(&id) else {
                continue;
            };
            if let Some(window) = state.hosts.get_mut(&id) {
                if window.update_monitor(display).is_err() {
                    error = Some("Presentation.OpenFailed");
                    retry = true;
                }
            } else {
                match WorkspaceHost::new(self.window, tab, display, self.locale) {
                    Ok(window)
                        if self
                            .session
                            .host
                            .register_workspace_host(window.handle())
                            .is_ok() =>
                    {
                        state.hosts.insert(id, window);
                    }
                    _ => {
                        error = Some("Presentation.OpenFailed");
                        retry = true;
                    }
                }
            }
        }

        let main = WindowHandle(self.window as isize);
        let assignments = self
            .session
            .live_panels()
            .filter(|panel| !panel.linked)
            .filter_map(|panel| {
                let handle = *self.session.live.get(&panel.id)?;
                let target = state
                    .hosts
                    .get(&panel.workspace_id)
                    .map_or(main, WorkspaceHost::handle);
                Some((handle, target))
            })
            .collect::<Vec<_>>();
        for (handle, target) in assignments {
            if self.session.host.workspace_host(handle) != Some(target)
                && self
                    .session
                    .host
                    .set_workspace_host(handle, target)
                    .is_err()
            {
                error = Some("Presentation.WaitForWindows");
                retry = true;
            }
        }
        for (id, window) in &mut state.hosts {
            let Some(tab) = self.session.profile.settings.workspace(id) else {
                continue;
            };
            let panels = panels_for(&self.session, self.agents.as_ref(), self.locale, id);
            if window
                .refresh(tab, &panels, self.locale, theme, settings)
                .is_err()
            {
                error = Some("Presentation.OpenFailed");
                retry = true;
            }
            window.show();
            if window.desktop_binding != tab.virtual_desktop {
                let moved = tab.virtual_desktop.as_deref().is_none_or(|value| {
                    value.parse().is_ok_and(|desktop| {
                        current_desktop_for(window.handle()) == Some(desktop)
                            || move_host_to_desktop(window.handle(), desktop)
                    })
                });
                if moved {
                    window.desktop_binding.clone_from(&tab.virtual_desktop);
                } else {
                    error = Some("Presentation.DesktopUnavailable");
                    retry = true;
                }
            }
            if sync_workspace(
                window,
                tab,
                &mut self.session.host,
                &self.session.profile.settings,
            )
            .is_err()
            {
                error = Some("Presentation.WaitForWindows");
                retry = true;
            }
        }
        state.retry = retry;
        if let Some(key) = error {
            self.set_status(self.locale.get(key).to_owned());
        }
    }

    pub(in crate::desktop::view) fn poll_workspace_windows(&mut self) {
        if self.poll_display_topology() {
            self.update_controls();
            return;
        }
        let state = &self.displays.presentations;
        if state.retry || !state.hosts.is_empty() {
            self.refresh_workspace_windows();
        }
    }

    pub(in crate::desktop::view) fn workspace_is_detached(&self, id: &str) -> bool {
        self.displays.presentations.hosts.contains_key(id)
    }

    pub(in crate::desktop::view) fn highlight_detached_panel(&self, panel: &str) -> bool {
        let Some(window) = self
            .session
            .profile
            .groups
            .panels
            .iter()
            .find(|saved| saved.id == panel)
            .and_then(|saved| self.displays.presentations.hosts.get(&saved.workspace_id))
        else {
            return false;
        };
        window.highlight(panel);
        true
    }

    pub(in crate::desktop) fn is_workspace_window(&self, hwnd: HWND) -> bool {
        self.displays
            .presentations
            .hosts
            .values()
            .any(|host| host.hwnd() == hwnd)
    }

    pub(in crate::desktop::view) fn open_detached_workspace(
        &mut self,
        id: &str,
        panel: Option<(&str, WindowHandle)>,
    ) -> bool {
        let Some(window) = self.displays.presentations.hosts.get_mut(id) else {
            return false;
        };
        if window_on_current_desktop(window.handle()) == Some(false) {
            self.set_status(self.locale.get("Presentation.SwitchDesktop").to_owned());
            return false;
        }
        window.reveal();
        if let Some((id, handle)) = panel {
            if window.zoomed().is_some_and(|zoom| zoom != id) {
                window.zoom(None);
            }
            if !window.contains_placement(handle) {
                window.zoom(Some(id.to_owned()));
            }
        }
        self.sync_detached(id);
        true
    }

    pub(super) fn presentation_menu(&mut self, anchor: HWND, id: &str) -> io::Result<bool> {
        self.presentation_options(anchor, id, false)
    }

    fn presentation_options(
        &mut self,
        anchor: HWND,
        id: &str,
        tab_actions: bool,
    ) -> io::Result<bool> {
        let is_detached = self.workspace_is_detached(id);
        let has_assignment = self
            .session
            .profile
            .settings
            .workspace(id)
            .is_some_and(|tab| tab.presentation_display.is_some() || tab.virtual_desktop.is_some());
        let displays = monitors().unwrap_or_default();
        let entries = [
            (
                self.locale.get("Presentation.OpenOnDisplay").to_owned(),
                !displays.is_empty(),
            ),
            (self.locale.get("Presentation.BindDesktop").to_owned(), true),
            (
                self.locale.get("Presentation.ReturnTab").to_owned(),
                has_assignment,
            ),
            (self.locale.get("Workflow.Open").to_owned(), is_detached),
        ];
        let has_windows = self
            .session
            .live_panels()
            .any(|panel| panel.workspace_id == id);
        let tab_entries = [
            (
                self.locale
                    .get("MainWindowCommands.UndockTabWindows")
                    .to_owned(),
                has_windows,
            ),
            (
                self.locale.get("MainWindowCommands.CloseTab").to_owned(),
                has_windows || self.session.profile.settings.workspaces.len() > 1,
            ),
            (
                self.locale.get("MainWindowCommands.Rename").to_owned(),
                true,
            ),
            (
                self.locale
                    .get("MainWindowCommands.TabBackground")
                    .to_owned(),
                true,
            ),
            (self.locale.get("Surface.Colors").to_owned(), true),
        ];
        let choices = entries
            .into_iter()
            .chain(tab_entries.into_iter().filter(|_| tab_actions));
        match popup(self.window, anchor, choices) {
            Some(0) => {
                let choices = displays
                    .iter()
                    .enumerate()
                    .map(|(index, monitor)| (display_label(self.locale, index, monitor), true));
                if let Some(index) = popup(self.window, anchor, choices) {
                    let chosen = &displays[index];
                    let displays = monitors()?;
                    if !displays.contains(chosen) {
                        self.display_gone();
                        return Ok(false);
                    }
                    let display = chosen.layout_key(&displays);
                    self.use_display_topology(displays);
                    let frame = self
                        .session
                        .checkpoint(self.locale.get("Presentation.OpenOnDisplay"));
                    if let Some(tab) = self.session.profile.settings.workspace_mut(id) {
                        tab.presentation_display = Some(display);
                    }
                    self.session.changed();
                    self.session.record(frame);
                    self.refresh_workspace_windows();
                    if self.session.profile.settings.selected_workspace == id
                        && self.workspace_is_detached(id)
                        && let Some(next) = self
                            .session
                            .profile
                            .settings
                            .workspaces
                            .iter()
                            .find(|tab| tab.id != id && !self.workspace_is_detached(&tab.id))
                            .map(|tab| tab.id.clone())
                    {
                        self.session.select(&next);
                    }
                    return Ok(true);
                }
            }
            Some(1) => {
                let Some(desktop) = current_desktop_for(WindowHandle(self.window as isize)) else {
                    self.set_status(
                        self.locale
                            .get("Presentation.DesktopUnavailable")
                            .to_owned(),
                    );
                    return Ok(false);
                };
                let frame = self
                    .session
                    .checkpoint(self.locale.get("Presentation.BindDesktop"));
                if let Some(tab) = self.session.profile.settings.workspace_mut(id) {
                    tab.virtual_desktop = Some(desktop.to_string());
                }
                self.use_display_topology(displays);
                self.session.changed();
                self.session.record(frame);
                return Ok(true);
            }
            Some(2) => return self.return_workspace(id),
            Some(3) => {
                self.open_detached_workspace(id, None);
            }
            Some(4) if tab_actions => return self.release_tab(id, false),
            Some(5) if tab_actions => return self.release_tab(id, true),
            Some(6) if tab_actions => return self.rename_workspace(self.window, id),
            Some(7) if tab_actions => return self.edit_tab_background(id),
            Some(8) if tab_actions => return self.edit_tab_surface(id),
            _ => {}
        }
        Ok(false)
    }

    pub(in crate::desktop) fn context_workspace(&mut self, anchor: HWND) -> bool {
        let Some(id) = self
            .tabs
            .iter()
            .find(|(_, button)| button.hwnd == anchor)
            .map(|(id, _)| id.clone())
        else {
            return false;
        };
        let action = self.presentation_options(anchor, &id, true);
        self.finish_workspace_event(action);
        true
    }

    pub(in crate::desktop::view) fn return_workspace(&mut self, id: &str) -> io::Result<bool> {
        if let Some(window) = self.displays.presentations.hosts.get(id) {
            if self
                .session
                .host
                .release_workspace_host(window.handle())
                .is_err()
            {
                self.set_status(self.locale.get("Presentation.WaitForWindows").to_owned());
                return Ok(false);
            }
            self.displays.presentations.hosts.remove(id);
        }
        let frame = self
            .session
            .checkpoint(self.locale.get("Presentation.ReturnTab"));
        if let Some(tab) = self.session.profile.settings.workspace_mut(id) {
            tab.presentation_display = None;
            tab.virtual_desktop = None;
            self.session.changed();
            self.session.record(frame);
        }
        Ok(true)
    }

    pub(in crate::desktop) fn workspace_event(&mut self, command: usize, host: HWND) -> bool {
        let Some(id) = self
            .displays
            .presentations
            .hosts
            .iter()
            .find(|(_, window)| window.hwnd() == host)
            .map(|(id, _)| id.clone())
        else {
            return false;
        };
        if command == workspace_host::SYNC {
            self.displays.presentations.hosts[&id].clear_pending_sync();
            self.sync_detached(&id);
            return true;
        }
        if command == workspace_host::WHEEL {
            if let Some((message, wp, lp)) = self.displays.presentations.hosts[&id].take_wheel() {
                if self.session.host.forward_wheel(message, wp, lp) {
                    return true;
                }
                if let Some(window) = self.displays.presentations.hosts.get_mut(&id)
                    && window.scroll(message, i32::from((wp >> 16) as i16))
                {
                    self.sync_detached(&id);
                    return true;
                }
            }
            return false;
        }
        let Ok(command) = u16::try_from(command) else {
            return false;
        };
        let result = match command {
            workspace_host::ADD => self.pick_window_into(host, &id),
            workspace_host::RETURN => self.return_workspace(&id),
            command => self.detached_panel_command(&id, host, command),
        };
        self.finish_workspace_event(result);
        true
    }

    pub(in crate::desktop::view) fn show_detached_notice(&mut self, show: bool, area: Rect) {
        let state = &mut self.displays.presentations;
        if show && state.notice.is_none() {
            let notice = (|| {
                let open =
                    Button::create(self.window, NOTICE_OPEN, self.locale.get("Workflow.Open"))?;
                let return_tab = Button::create(
                    self.window,
                    NOTICE_RETURN,
                    self.locale.get("Presentation.ReturnTab"),
                )?;
                Ok::<_, io::Error>(Notice { open, return_tab })
            })();
            state.notice = notice.ok();
        }
        if let Some(notice) = &mut state.notice {
            let width = scaled(self.dpi, 145).min(area.width / 2);
            let height = scaled(self.dpi, 29);
            let gap = scaled(self.dpi, 6);
            let x = area.x + (area.width - (2 * width + gap)) / 2;
            let y = area.y + area.height / 2 + scaled(self.dpi, 10);
            notice
                .open
                .position(show.then(|| Rect::new(x, y, width, height)));
            notice
                .return_tab
                .position(show.then(|| Rect::new(x + width + gap, y, width, height)));
        }
    }

    pub(in crate::desktop::view) fn detached_notice_button(&self, id: u16) -> Option<&Button> {
        let notice = self.displays.presentations.notice.as_ref()?;
        match id {
            NOTICE_OPEN => Some(&notice.open),
            NOTICE_RETURN => Some(&notice.return_tab),
            _ => None,
        }
    }

    fn sync_detached(&mut self, id: &str) {
        if let Some(window) = self.displays.presentations.hosts.get_mut(id)
            && let Some(tab) = self.session.profile.settings.workspace(id)
            && sync_workspace(
                window,
                tab,
                &mut self.session.host,
                &self.session.profile.settings,
            )
            .is_err()
        {
            self.displays.presentations.retry = true;
        }
    }

    fn detached_panel_command(&mut self, id: &str, host: HWND, command: u16) -> io::Result<bool> {
        let Some(window) = self.displays.presentations.hosts.get(id) else {
            return Ok(false);
        };
        let Some((panel, direct)) = window.panel(command) else {
            return Ok(false);
        };
        if direct {
            self.session.activate(panel.handle)?;
            return Ok(false);
        }
        let zoomed = window.zoomed() == Some(panel.id.as_str());
        let options = [
            (
                self.locale
                    .get(if panel.linked {
                        "Compatibility.OpenLinked"
                    } else {
                        "MainWindowCommands.SelectPanel"
                    })
                    .to_owned(),
                true,
            ),
            (
                self.locale
                    .get(if zoomed {
                        "MainWindowCommands.ReturnToGrid"
                    } else {
                        "MainWindowCommands.Zoom"
                    })
                    .to_owned(),
                true,
            ),
            (
                self.locale.get("MainWindowCommands.MoveToTab").to_owned(),
                self.session.profile.settings.workspaces.len() > 1,
            ),
            (
                self.locale.get("MainWindowCommands.Undock").to_owned(),
                true,
            ),
            (
                self.locale.get("ForegroundCapture.Link").to_owned(),
                !panel.linked,
            ),
            (self.locale.get("Surface.Colors").to_owned(), true),
            (
                self.locale.get("MainWindowCommands.Rename").to_owned(),
                true,
            ),
            (
                self.locale
                    .get("MainWindowCommands.ClearAttention")
                    .to_owned(),
                self.panel_needs_attention(&panel.id),
            ),
            (
                format!(
                    "{}{}",
                    if self.panel_is_pinned(&panel.id) {
                        "✓ "
                    } else {
                        ""
                    },
                    self.locale.get("Workflow.PinPanel")
                ),
                true,
            ),
            (
                self.locale.get("MainWindowCommands.SetUpHooks").to_owned(),
                true,
            ),
        ];
        // SAFETY: The control ID came from a live child of this checked workspace host.
        let anchor = unsafe { GetDlgItem(host, i32::from(command)) };
        match popup(host, anchor, options) {
            Some(0) => {
                self.session.remember_activation(&panel.id);
                self.sync_detached(id);
                self.session.activate(panel.handle)?;
                Ok(false)
            }
            Some(1) => {
                if let Some(window) = self.displays.presentations.hosts.get_mut(id) {
                    window.zoom((!zoomed).then_some(panel.id));
                }
                self.sync_detached(id);
                Ok(false)
            }
            Some(2) => self.move_detached_panel(host, anchor, id, &panel.id),
            Some(3) => {
                let frame = self
                    .session
                    .checkpoint(self.locale.get("WorkspaceSession.UndockWindows"));
                self.session.release(&panel.id)?;
                self.session.record(frame);
                Ok(true)
            }
            Some(4) => {
                let frame = self
                    .session
                    .checkpoint(self.locale.get("Compatibility.LinkWindow"));
                self.session.keep_external(&panel.id)?;
                self.session.record(frame);
                Ok(true)
            }
            Some(5) => self.edit_panel_surface_in(host, &panel.id),
            Some(6) => self.rename_panel(host, &panel.id),
            Some(7) => {
                self.clear_panel_attention(&panel.id);
                Ok(false)
            }
            Some(8) => self.toggle_pinned_panel(&panel.id),
            Some(9) => self.hook_setup_menu_in(host, anchor, Some(&panel.id)),
            _ => Ok(false),
        }
    }

    fn move_detached_panel(
        &mut self,
        host: HWND,
        anchor: HWND,
        tab: &str,
        panel: &str,
    ) -> io::Result<bool> {
        let tabs: Vec<_> = self
            .session
            .profile
            .settings
            .workspaces
            .iter()
            .filter(|workspace| workspace.id != tab)
            .collect();
        let items = tabs.iter().map(|workspace| {
            (
                workspace.name.clone(),
                self.session.available_slot(&workspace.id, None).is_some(),
            )
        });
        let Some(target) = popup(host, anchor, items).and_then(|index| tabs.get(index)) else {
            return Ok(false);
        };
        let id = target.id.clone();
        let frame = self
            .session
            .checkpoint(self.locale.get("WorkspaceSession.MoveWindows"));
        self.session.move_panel(panel, &id)?;
        self.session.record(frame);
        Ok(true)
    }

    fn finish_workspace_event(&mut self, result: io::Result<bool>) {
        match result {
            Ok(true) => self.update_controls(),
            Ok(false) => {}
            Err(error) => self.set_status(error.to_string()),
        }
    }
}

fn panels_for(
    session: &crate::desktop::session::Session,
    agents: Option<&crate::desktop::agents::Agents>,
    locale: Locale,
    workspace: &str,
) -> Vec<Panel> {
    let mut panels = session
        .live_panels()
        .filter(|panel| panel.workspace_id == workspace)
        .filter_map(|panel| {
            let handle = *session.live.get(&panel.id)?;
            let title = if panel.alias.is_empty() {
                &panel.title
            } else {
                &panel.alias
            };
            let status = agents
                .and_then(|agents| agents.activity.panel(&panel.id))
                .map(|activity| activity.status)
                .filter(|status| {
                    !matches!(
                        status,
                        windowdock_agent::Status::Clear | windowdock_agent::Status::Probe
                    )
                });
            let caption = status.map_or_else(
                || title.clone(),
                |status| format!("{title} · {}", locale.get(status_key(status))),
            );
            let default = session.profile.settings.window_style.as_ref();
            let local = panel.style.as_ref();
            let style = (default.is_some() || local.is_some())
                .then(|| SurfaceStyle::effective(default, local));
            Some(Panel {
                id: panel.id.clone(),
                slot: panel.order,
                handle,
                caption,
                linked: panel.linked,
                style,
            })
        })
        .collect::<Vec<_>>();
    panels.sort_by_key(|panel| panel.slot);
    panels
}

fn sync_workspace(
    window: &mut WorkspaceHost,
    tab: &windowdock_profile::Workspace,
    backend: &mut windowdock_windows::DockHost,
    settings: &windowdock_profile::Settings,
) -> io::Result<()> {
    let (visible, placements) = window.placements(settings, tab);
    backend.synchronize_host(window.handle(), visible, &placements)
}
