mod keys;
mod lists;
mod magnet;
mod rules;

pub(in crate::desktop) use magnet::{MAGNET_TIMER, Magnet};

use std::io;

use windowdock_agent::AgentSignal;
use windowdock_windows::{WindowCandidate, WindowHandle, candidate_for, foreground_window};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{IsIconic, SW_MINIMIZE, SetForegroundWindow, ShowWindow},
};

use super::dialog_widgets as widgets;
use super::{ADD, Desktop};
use crate::desktop::{
    hotkeys,
    session::{CaptureOptions, Destination, Rule, RuleDecision, evaluate_rules},
    ui::popup,
};

pub(super) const ACTIONS: &[&str] = &[
    "MainWindowCommands.FindWindow",
    "RuleDialogs.CaptureRules",
    "Workflow.CollectOptions",
    "Workflow.CaptureReport",
    "Workflow.Shortcuts",
    "MainWindowCommands.UndoAction",
    "Workflow.ReturnAllWindows",
    "MainWindow.CaptureWindowsAsYouDragThem",
];

impl Desktop {
    pub(super) fn capture_signals(&self) -> Vec<AgentSignal> {
        self.agents
            .as_ref()
            .map(|agents| {
                agents
                    .activity
                    .signals()
                    .filter(|signal| signal.directory.is_some())
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(super) fn capture_actions(&self) -> Vec<(String, bool)> {
        ACTIONS
            .iter()
            .enumerate()
            .map(|(index, key)| {
                let enabled = match index {
                    3 => !self.session.collection_results().is_empty(),
                    5 => self.session.undo_name().is_some(),
                    6 => !self.session.live.is_empty(),
                    _ => true,
                };
                let label = self.locale.get(key);
                let label = if index == 7 && self.session.profile.settings.magnet {
                    format!("✓ {label}")
                } else {
                    label.to_owned()
                };
                (label, enabled)
            })
            .collect()
    }

    pub(super) fn run_capture_action(&mut self, index: usize) -> io::Result<bool> {
        match index {
            0 => self.search_windows(),
            1 => self.edit_rules(),
            2 => self.preview_collection(),
            3 => self.collection_report(),
            4 => self.edit_shortcuts(),
            5 => self.undo_layout(),
            6 => self.return_all_windows(),
            7 => {
                let enabled = !self.session.profile.settings.magnet;
                self.magnet.set(enabled)?;
                self.session.profile.settings.magnet = enabled;
                self.session.changed();
                Ok(false)
            }
            _ => Ok(false),
        }
    }

    pub(in crate::desktop) fn collect_context(&mut self, anchor: HWND) -> bool {
        if anchor != self.toolbar[usize::from(super::COLLECT - ADD)].hwnd {
            return false;
        }
        let options = [
            (self.locale.get("Workflow.CollectOptions").to_owned(), true),
            (
                self.locale.get("RuleDialogs.TerminalsOnly").to_owned(),
                true,
            ),
            (
                self.locale.get("Workflow.CaptureReport").to_owned(),
                !self.session.collection_results().is_empty(),
            ),
        ];
        let result = match popup(self.window, anchor, options) {
            Some(0) => self.preview_collection(),
            Some(1) => self.collect_options(
                CaptureOptions {
                    terminals: true,
                    ..CaptureOptions::default()
                },
                None,
            ),
            Some(2) => self.collection_report(),
            _ => Ok(false),
        };
        self.finish_capture(result);
        true
    }

    fn finish_capture(&mut self, result: io::Result<bool>) {
        match result {
            Ok(true) => self.update_controls(),
            Ok(false) if self.layout_dirty => self.sync(),
            Err(error) => {
                self.set_status(error.to_string());
                self.update_controls();
            }
            _ => {}
        }
    }

    pub(super) fn pick_window(&mut self, _anchor: HWND) -> io::Result<bool> {
        let workspace = self.session.profile.settings.selected_workspace.clone();
        self.pick_window_into(self.window, &workspace)
    }

    pub(in crate::desktop::view) fn pick_window_into(
        &mut self,
        owner: HWND,
        workspace: &str,
    ) -> io::Result<bool> {
        let Some(tab) = self.session.profile.settings.workspace(workspace) else {
            return Ok(false);
        };
        let windows = self.session.catalog_including_minimized(true)?;
        let signals = self.capture_signals();
        let directories = windows
            .iter()
            .map(|window| self.session.directory_for(window, &windows, &signals))
            .collect::<Vec<_>>();
        let rows = windows
            .iter()
            .zip(&directories)
            .map(|(window, directory)| self.desktop_search_row(window, directory.as_deref()))
            .collect::<Vec<_>>();
        let used = self
            .session
            .live_panels()
            .filter(|panel| panel.workspace_id == workspace)
            .count();
        let capacity = tab.capacity.saturating_sub(used);
        let Some((selected, link)) = lists::pick(owner, self.locale, &rows, Some(capacity), None)?
        else {
            return Ok(false);
        };
        let frame = self
            .session
            .checkpoint(self.locale.get("WorkspaceSession.AddWindow"));
        let mut count = 0;
        let mut error = None;
        for index in selected {
            match self.session.attach_with(
                &windows[index],
                workspace,
                Destination::Exact,
                link,
                directories[index].clone(),
            ) {
                Ok(_) => count += 1,
                Err(failed) => {
                    error.get_or_insert(failed);
                }
            }
        }
        if count > 0 {
            self.session.record(frame);
            self.set_status(String::new());
        }
        error.map_or(Ok(count > 0), Err)
    }

    pub(super) fn collect_windows(&mut self) -> io::Result<bool> {
        self.collect_options(CaptureOptions::default(), None)
    }

    fn collect_options(
        &mut self,
        options: CaptureOptions,
        snapshot: Option<Vec<WindowCandidate>>,
    ) -> io::Result<bool> {
        let windows = match snapshot {
            Some(windows) => windows,
            None => self.session.catalog_including_minimized(true)?,
        };
        let signals = self.capture_signals();
        let frame = self
            .session
            .checkpoint(self.locale.get("WorkspaceSession.CollectDesktopWindows"));
        let added = self.session.collect(&windows, &options, &signals);
        if added > 0 {
            self.session.record(frame);
        }
        let skipped = self
            .session
            .collection_results()
            .len()
            .saturating_sub(added);
        let status = self
            .locale
            .get("Workflow.CaptureSummary")
            .replace("{0}", &added.to_string())
            .replace("{1}", &skipped.to_string());
        self.set_status(status);
        Ok(added > 0)
    }

    fn preview_collection(&mut self) -> io::Result<bool> {
        let windows = self.session.catalog_including_minimized(true)?;
        let signals = self.capture_signals();
        let options =
            lists::collection_options(self.window, self.locale, &self.session, &windows, &signals)?;
        match options {
            Some(options) => self.collect_options(options, Some(windows)),
            None => Ok(false),
        }
    }

    fn collection_report(&self) -> io::Result<bool> {
        let text = self
            .session
            .collection_results()
            .iter()
            .map(|result| lists::capture_label(self.locale, result))
            .collect::<Vec<_>>()
            .join("\n");
        super::terminal_ui::show_readonly_text(
            self.window,
            self.locale,
            self.locale.get("Workflow.CaptureReport"),
            &text,
        )?;
        Ok(false)
    }

    fn desktop_search_row(
        &self,
        window: &WindowCandidate,
        directory: Option<&str>,
    ) -> lists::SearchRow {
        let minimized = if window.is_minimized {
            self.locale.get("BasicDialogs.Minimized")
        } else {
            ""
        };
        let detail = format!(
            "{} · {}{minimized} · {}",
            self.locale.get("WindowSearch.Desktop"),
            window.process_name,
            directory.unwrap_or(&window.executable_path),
        );
        lists::SearchRow {
            title: window.title.clone(),
            searchable: format!("{} {detail} {}", window.title, window.executable_path),
            detail,
            desktop: true,
            directory: directory.map(str::to_owned),
        }
    }

    fn search_windows(&mut self) -> io::Result<bool> {
        let windows = self.session.catalog_including_minimized(true)?;
        let signals = self.capture_signals();
        let folders: Vec<_> = windows
            .iter()
            .map(|window| self.session.directory_for(window, &windows, &signals))
            .collect();
        let mut panels: Vec<_> = self
            .session
            .profile
            .groups
            .panels
            .iter()
            .filter(|panel| self.session.live.contains_key(&panel.id))
            .collect();
        panels.sort_by_key(|panel| std::cmp::Reverse(panel.activated_utc));
        let mut rows = panels
            .iter()
            .map(|panel| {
                let caption = if panel.alias.is_empty() {
                    &panel.title
                } else {
                    &panel.alias
                };
                let tab = self
                    .session
                    .profile
                    .settings
                    .workspace(&panel.workspace_id)
                    .map_or("", |tab| &tab.name);
                let project = panel.project_id.as_deref().and_then(|id| {
                    self.session
                        .profile
                        .settings
                        .projects
                        .iter()
                        .find(|project| project["Id"].as_str() == Some(id))
                });
                let project_name = project
                    .and_then(|project| project["Name"].as_str())
                    .unwrap_or_default();
                let panel_activity = self
                    .agents
                    .as_ref()
                    .and_then(|agents| agents.activity.panel(&panel.id));
                let folder = panel
                    .project_directory
                    .as_deref()
                    .or_else(|| panel_activity.and_then(|activity| activity.directory.as_deref()))
                    .or_else(|| {
                        let id = panel.command_id.as_deref()?;
                        project?["Commands"]
                            .as_array()?
                            .iter()
                            .find(|command| command["Id"].as_str() == Some(id))?["Directory"]
                            .as_str()
                    })
                    .unwrap_or_default();
                let status = panel_activity.map_or("", |activity| {
                    self.locale
                        .get(crate::desktop::agents::status_key(activity.status))
                });
                let exe = panel.executable_path.as_deref().unwrap_or_default();
                let detail = [tab, &panel.process_name, project_name, folder, status]
                    .into_iter()
                    .filter(|value| !value.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · ");
                lists::SearchRow {
                    title: caption.clone(),
                    searchable: format!("{caption} {} {detail} {exe}", panel.title),
                    detail,
                    desktop: false,
                    directory: (!folder.is_empty()).then(|| folder.to_owned()),
                }
            })
            .collect::<Vec<_>>();
        rows.extend(
            windows
                .iter()
                .zip(&folders)
                .map(|(window, folder)| self.desktop_search_row(window, folder.as_deref())),
        );
        let Some((selected, link)) = lists::pick(
            self.window,
            self.locale,
            &rows,
            None,
            Some(&self.tasks.git_index),
        )?
        else {
            return Ok(false);
        };
        let Some(&index) = selected.first() else {
            return Ok(false);
        };
        let id = if let Some(panel) = panels.get(index) {
            panel.id.clone()
        } else {
            let index = index - panels.len();
            let workspace = self.session.profile.settings.selected_workspace.clone();
            let frame = self
                .session
                .checkpoint(self.locale.get("WorkspaceSession.AddWindow"));
            let id = self.session.attach_with(
                &windows[index],
                &workspace,
                Destination::Overflow { create: true },
                link,
                folders[index].clone(),
            )?;
            self.session.record(frame);
            id
        };
        self.activate_window(&id)
    }

    pub(super) fn activate_window(&mut self, id: &str) -> io::Result<bool> {
        let (Some(panel), Some(&handle)) = (
            self.session
                .profile
                .groups
                .panels
                .iter()
                .find(|panel| panel.id == id),
            self.session.live.get(id),
        ) else {
            return Ok(false);
        };
        let workspace = panel.workspace_id.clone();
        let linked = panel.linked;
        self.session.select(&workspace);
        self.session.remember_activation(id);
        if self.workspace_is_detached(&workspace) {
            if self.open_detached_workspace(&workspace, (!linked).then_some((id, handle))) {
                self.update_controls();
                self.session.activate(handle)?;
            }
            return Ok(false);
        }
        self.show_workspace();
        if self
            .session
            .zoomed
            .as_deref()
            .is_some_and(|zoom| zoom != id)
        {
            self.session.zoomed = None;
        }
        self.update_controls();
        if !linked
            && !self
                .placements
                .iter()
                .any(|placement| placement.window == handle)
        {
            self.session.zoomed = Some(id.to_owned());
            self.layout_dirty = true;
            self.sync();
        }
        self.session.activate(handle)?;
        Ok(false)
    }

    fn edit_rules(&mut self) -> io::Result<bool> {
        let settings = &self.session.profile.settings;
        let windows = self.session.catalog_including_minimized(true)?;
        let signals = self.capture_signals();
        let folders: Vec<_> = windows
            .iter()
            .map(|window| self.session.directory_for(window, &windows, &signals))
            .collect();
        let result = rules::manager(
            self.window,
            self.locale,
            self.session.rules(),
            settings.automatic_rules,
            rules::RulePreview {
                workspaces: &settings.workspaces,
                current: &settings.selected_workspace,
                windows: &windows,
                folders: &folders,
            },
        )?;
        if let Some((rules, automatic)) = result {
            let settings = &mut self.session.profile.settings;
            settings.rules = rules.iter().map(Rule::to_json).collect();
            settings.automatic_rules = automatic;
            self.session.changed();
            return Ok(true);
        }
        Ok(false)
    }

    pub(super) fn rule_from_panel(&mut self, id: &str, exclude: bool) -> io::Result<bool> {
        let Some(panel) = self
            .session
            .profile
            .groups
            .panels
            .iter()
            .find(|panel| panel.id == id)
        else {
            return Ok(false);
        };
        let name = if panel.alias.is_empty() {
            &panel.title
        } else {
            &panel.alias
        };
        let mut rule = Rule::new(&panel.workspace_id, name);
        rule.exclude = exclude;
        rule.link = panel.linked;
        rule.process.clone_from(&panel.process_name);
        rule.title.clone_from(&panel.title);
        rule.executable = panel.executable_path.clone().unwrap_or_default();
        rule.directory = panel.project_directory.clone().unwrap_or_default();
        let result = rules::editor(
            self.window,
            self.locale,
            rule,
            &self.session.profile.settings.workspaces,
        )?;
        if let Some(rule) = result {
            self.session.profile.settings.rules.push(rule.to_json());
            self.session.changed();
        }
        Ok(false)
    }

    fn edit_shortcuts(&mut self) -> io::Result<bool> {
        let settings = &mut self.session.profile.settings;
        let result = keys::shortcuts(
            self.window,
            self.locale,
            settings.shortcuts.as_ref(),
            &self.hotkeys,
        )?;
        if let Some(value) = result {
            settings.shortcuts = Some(value);
            self.hotkeys.register(settings.shortcuts.as_ref());
            self.session.changed();
            let conflicts: Vec<_> = hotkeys::COMMANDS
                .iter()
                .filter(|&&(id, _, _)| self.hotkeys.unavailable(id))
                .map(|&(id, name, _)| hotkeys::label(self.locale, id, name))
                .collect();
            self.set_status(if conflicts.is_empty() {
                String::new()
            } else {
                self.locale
                    .get("Workflow.ShortcutConflicts")
                    .replace("{0}", &conflicts.join(", "))
            });
        }
        Ok(false)
    }

    fn return_all_windows(&mut self) -> io::Result<bool> {
        let frame = self
            .session
            .checkpoint(self.locale.get("WorkspaceSession.UndockWindows"));
        self.session.profile.settings.automatic_rules = false;
        self.magnet.set(false)?;
        self.session.profile.settings.magnet = false;
        self.session.changed();
        let live: Vec<_> = self.session.live.keys().cloned().collect();
        let mut failed = None;
        for id in &live {
            if let Err(error) = self.session.release(id) {
                failed.get_or_insert(error);
            }
        }
        if self.session.live.len() < live.len() {
            self.session.record(frame);
        }
        failed.map_or(Ok(true), Err)
    }

    fn undo_layout(&mut self) -> io::Result<bool> {
        let Some((name, pending)) = self.session.undo()? else {
            return Ok(false);
        };
        self.scroll = 0;
        self.set_status(
            self.locale
                .get(if pending == 0 {
                    "WorkspaceSession.Undone"
                } else {
                    "Snapshots.UndoPending"
                })
                .replace("{0}", &name)
                .replace("{1}", &pending.to_string()),
        );
        Ok(true)
    }

    fn capture_foreground(&mut self, foreground: Option<WindowHandle>) -> io::Result<bool> {
        let windows = self.session.catalog_including_minimized(true)?;
        let active = windows
            .iter()
            .find(|window| Some(window.handle) == foreground);
        self.show_workspace();
        let Some(window) = active else {
            self.set_status(self.locale.get("ForegroundCapture.Unavailable").to_owned());
            return Ok(false);
        };
        let signals = self.capture_signals();
        let folder = self.session.directory_for(window, &windows, &signals);
        let rules = self.session.rules();
        let (preferred, link) = match evaluate_rules(&rules, window, folder.as_deref()) {
            RuleDecision::Excluded(rule) => {
                self.set_status(
                    self.locale
                        .get("ForegroundCapture.Excluded")
                        .replace("{0}", &rule.name),
                );
                return Ok(false);
            }
            RuleDecision::Capture(rule) => (rule.workspace.as_str(), rule.link),
            RuleDecision::None => (
                self.session.profile.settings.selected_workspace.as_str(),
                false,
            ),
        };
        let targets = self
            .session
            .profile
            .settings
            .workspaces
            .iter()
            .filter_map(|tab| {
                self.session
                    .available_slot(&tab.id, None)
                    .map(|slot| (tab, slot))
            })
            .collect::<Vec<_>>();
        if targets.is_empty() {
            self.set_status(self.locale.get("ForegroundCapture.NoSpace").to_owned());
            return Ok(false);
        }
        let selected = targets
            .iter()
            .position(|(tab, _)| tab.id == preferred)
            .or_else(|| {
                targets
                    .iter()
                    .position(|(tab, _)| tab.id == self.session.profile.settings.selected_workspace)
            })
            .unwrap_or_default();
        let labels = targets
            .iter()
            .map(|(tab, slot)| {
                self.locale
                    .get(if tab.layout == "custom" {
                        "ForegroundCapture.FirstArea"
                    } else {
                        "ForegroundCapture.Slot"
                    })
                    .replace("{0}", &tab.name)
                    .replace("{1}", &(slot + 1).to_string())
            })
            .collect::<Vec<_>>();
        let Some((target, linked)) =
            rules::foreground(self.window, self.locale, window, &labels, selected, link)?
        else {
            return Ok(false);
        };
        let Some(live) = candidate_for(window.handle, true)
            .filter(|candidate| window.is_alive() && self.session.can_capture(candidate))
        else {
            self.set_status(self.locale.get("ForegroundCapture.Unavailable").to_owned());
            return Ok(false);
        };
        let tab = targets[target].0;
        let tab_name = tab.name.clone();
        let workspace = tab.id.clone();
        let frame = self
            .session
            .checkpoint(self.locale.get("WorkspaceSession.AddWindow"));
        let id = self
            .session
            .attach_with(&live, &workspace, Destination::Exact, linked, folder)?;
        self.session.record(frame);
        self.activate_window(&id)?;
        self.set_status(
            self.locale
                .get("ForegroundCapture.Captured")
                .replace("{0}", &live.title)
                .replace("{1}", &tab_name),
        );
        Ok(true)
    }

    pub(in crate::desktop) fn global_shortcut(&mut self, id: i32, chord: u32) {
        if self.hotkeys.receives(id, chord) {
            let foreground = foreground_window();
            let result = if id == hotkeys::CAPTURE {
                self.capture_foreground(foreground)
            } else {
                self.run_shortcut(id)
            };
            self.finish_capture(result);
        }
    }

    pub(in crate::desktop) fn shell_shortcut(&mut self, id: i32) {
        let result = match id {
            1 => {
                self.session.zoomed = None;
                self.scroll = 0;
                Ok(true)
            }
            2 => {
                let frame = self
                    .session
                    .checkpoint(self.locale.get("WorkspaceSession.NewTab"));
                self.session.add_tab();
                self.session.record(frame);
                self.scroll = 0;
                Ok(true)
            }
            3 => {
                self.select_all_panels();
                Ok(false)
            }
            _ => self.run_shortcut(id),
        };
        self.finish_capture(result);
    }

    fn run_shortcut(&mut self, id: i32) -> io::Result<bool> {
        match id {
            hotkeys::FIRST_WORKSPACE..=hotkeys::LAST_WORKSPACE => {
                let index = (id - hotkeys::FIRST_WORKSPACE) as usize;
                if let Some(tab) = self.session.profile.settings.workspaces.get(index) {
                    self.session.select(&tab.id.clone());
                    self.show_workspace();
                    self.scroll = 0;
                    return Ok(true);
                }
                Ok(false)
            }
            hotkeys::ADD_WINDOWS => {
                self.show_workspace();
                self.pick_window(self.toolbar[0].hwnd)
            }
            hotkeys::FIND => {
                self.show_workspace();
                self.search_windows()
            }
            hotkeys::ZOOM => {
                if self.session.zoomed.take().is_none() {
                    let active = self
                        .session
                        .profile
                        .settings
                        .current()
                        .active_panel_id
                        .as_deref();
                    self.session.zoomed = self
                        .session
                        .panels()
                        .into_iter()
                        .find(|panel| Some(panel.id.as_str()) == active)
                        .map(|panel| panel.id.clone())
                        .or_else(|| self.panes.first().map(|pane| pane.id.clone()));
                }
                self.show_workspace();
                self.scroll = 0;
                Ok(true)
            }
            hotkeys::MINIMIZE | hotkeys::SHOW | hotkeys::TOGGLE => {
                // SAFETY: this is our own live host, triggered by an explicit registered shortcut.
                let minimized = unsafe { IsIconic(self.window) != 0 };
                if id == hotkeys::MINIMIZE || id == hotkeys::TOGGLE && !minimized {
                    // SAFETY: the window is owned by this UI thread.
                    unsafe { ShowWindow(self.window, SW_MINIMIZE) };
                } else {
                    self.show_workspace();
                    // SAFETY: Win32 validates foreground permission for this user-initiated activation.
                    unsafe { SetForegroundWindow(self.window) };
                }
                self.sync();
                Ok(false)
            }
            hotkeys::UNDO => self.undo_layout(),
            hotkeys::PREVIOUS => {
                if let Some(id) = self.previous_panel() {
                    return self.activate_window(&id);
                }
                Ok(false)
            }
            hotkeys::NEXT_AGENT => {
                self.next_agent();
                Ok(false)
            }
            _ => Ok(false),
        }
    }

    fn previous_panel(&self) -> Option<String> {
        let active = self
            .session
            .profile
            .settings
            .current()
            .active_panel_id
            .as_deref();
        self.session
            .profile
            .groups
            .panels
            .iter()
            .filter(|panel| {
                panel.activated_utc != 0
                    && Some(panel.id.as_str()) != active
                    && self.session.live.contains_key(&panel.id)
            })
            .max_by_key(|panel| panel.activated_utc)
            .map(|panel| panel.id.clone())
    }

    fn next_agent(&mut self) {
        let active = self
            .session
            .profile
            .settings
            .current()
            .active_panel_id
            .as_deref();
        let next = self.agents.as_ref().and_then(|agents| {
            let activities: Vec<_> = agents
                .activity
                .activities()
                .into_iter()
                .filter(|activity| {
                    activity.needs_attention()
                        && activity
                            .panel_id
                            .as_ref()
                            .is_some_and(|id| self.session.live.contains_key(id))
                })
                .collect();
            let index = activities
                .iter()
                .position(|activity| activity.panel_id.as_deref() == active)
                .map_or(0, |index| index + 1);
            activities
                .get(index)
                .or_else(|| activities.first())
                .map(|activity| activity.key.clone())
        });
        if let Some(key) = next {
            self.open_live(&key);
        } else {
            self.set_status(self.locale.get("Workflow.NoWaitingAgents").to_owned());
        }
    }

    pub(super) fn poll_capture(&mut self) -> bool {
        if let Some(foreground) = foreground_window()
            && let Some(id) = self
                .session
                .live
                .iter()
                .find_map(|(id, handle)| (*handle == foreground).then_some(id.clone()))
        {
            self.session.remember_activation(&id);
        }
        if self.session.profile.settings.automatic_rules
            && !self.session.profile.settings.rules.is_empty()
        {
            let signals = self.capture_signals();
            return self
                .session
                .run_automatic_rules(&signals)
                .unwrap_or_else(|error| {
                    eprintln!("WindowDock capture: {error}");
                    false
                });
        }
        false
    }
}
