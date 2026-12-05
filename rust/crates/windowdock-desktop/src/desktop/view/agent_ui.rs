use std::{
    cmp::Ordering,
    collections::HashMap,
    io,
    ptr::null,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering as AtomicOrdering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use windowdock_agent::{InboxEntry, Provider, Status, current_ticks, session_key};
use windowdock_profile::SavedPanel;
use windowdock_projects::read_projects;
use windowdock_windows::{
    TerminalWindow, WindowCandidate, WindowHandle, focus_terminal_pane, foreground_window,
    terminal_single_pane,
};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM},
        UI::{
            Shell::ShellExecuteW,
            WindowsAndMessaging::{
                IsIconic, KillTimer, PostMessageW, SW_RESTORE, SW_SHOW, SetTimer, ShowWindow,
            },
        },
    },
    core::w,
};

use super::{AGENTS, Desktop};
use crate::desktop::{
    agent_card::{Action, AgentCard, Mode, Row, Target},
    agent_tray::{Tray, TrayAction},
    agents::{AGENT_EVENTS, TestState, status_key},
    ui::{Palette, popup, redraw, wide},
};

pub(in crate::desktop) const HIGHLIGHT_TIMER: usize = 2;
const HIGHLIGHT_TIME: Duration = Duration::from_secs(4);

const FOREGROUND_TIMEOUT: Duration = Duration::from_millis(500);
const FOREGROUND_POLL: Duration = Duration::from_millis(25);

pub(super) struct AgentActivation {
    result: mpsc::Receiver<io::Result<bool>>,
    request: AgentNavigation,
    target: AgentTarget,
    cancelled: Arc<AtomicBool>,
    previous_foreground: Option<WindowHandle>,
    queued: Option<AgentNavigation>,
}

struct AgentTarget {
    window: WindowCandidate,
    workspace: String,
    owner: Option<WindowHandle>,
    terminal: TerminalRoute,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum TerminalRoute {
    Window,
    SinglePane,
    Pane { tab: String, index: u32 },
}

struct AgentNavigation {
    panel: String,
    key: String,
    inbox_id: Option<String>,
    hook_test: Option<String>,
}

impl Desktop {
    pub(in crate::desktop) fn update_agent_events(&mut self) {
        self.poll_terminal_ui();
        self.finish_agent_activation();
        let Some(agents) = &mut self.agents else {
            return;
        };
        let previous_test = agents.hook_test.as_ref().map(|test| test.state);
        let notices = agents.drain(&mut self.session, |id| {
            !self.projects.checking_conversation(id)
        });
        for notice in notices {
            if notice.status == Status::Done && !self.session.profile.settings.notify_on_completion
            {
                continue;
            }
            let label = self.entry_label(&notice);
            if let Some(tray) = &mut self.tray {
                tray.notify(TrayAction::Activate(notice.id), &label);
            }
        }
        self.refresh_hook_test(previous_test);
        self.refresh_agent_controls();
    }

    pub(super) fn refresh_agent_controls(&mut self) {
        self.repaint_workspace_attention();
        let git_labels = self.git_labels();
        for pane in &mut self.panes {
            let status = self
                .agents
                .as_ref()
                .and_then(|agents| agents.activity.panel(&pane.id))
                .map_or(Status::Clear, |value| value.status);
            let mut caption = if matches!(status, Status::Clear | Status::Probe) {
                pane.caption.clone()
            } else {
                format!("{} · {}", pane.caption, self.locale.get(status_key(status)))
            };
            if let Some(git) = git_labels.get(&pane.id) {
                caption.push_str(" · ");
                caption.push_str(git);
            }
            pane.header.label(caption);
        }
        let Some(agents) = &self.agents else {
            return;
        };
        let now = current_ticks();
        let unread = agents.inbox.unread(now).count();
        self.toolbar_extras.unread = unread;
        let label = if unread == 0 {
            self.locale.get("Workflow.AgentActivity").to_owned()
        } else {
            self.locale
                .get("AgentInbox.UnreadCount")
                .replace("{0}", &unread.to_string())
        };
        self.toolbar[usize::from(AGENTS - 1)].label(label);
        let Some(mode) = self.card.as_ref().map(|card| card.mode) else {
            return;
        };
        let mut empty = "Workflow.NoAgentActivity";
        let rows = match mode {
            Mode::Inbox | Mode::History => {
                if mode == Mode::Inbox {
                    empty = "AgentInbox.NoUnread";
                }
                let groups = Self::group_inbox(agents.inbox.recent(now), mode == Mode::Inbox, now);
                let projects = read_projects(&self.session.profile).unwrap_or_default();
                let mut rows = Vec::new();
                for group in groups {
                    for (index, entry) in group.into_iter().enumerate() {
                        let header = (index == 0).then(|| {
                            entry
                                .project_key
                                .as_ref()
                                .and_then(|key| projects.iter().find(|project| &project.id == key))
                                .map(|project| project.name.as_str())
                                .or(entry.project_label.as_deref())
                                .unwrap_or_else(|| self.locale.get("AgentInbox.OtherSessions"))
                                .to_owned()
                        });
                        let (review, summary) = self.task_review_entry(entry, &projects);
                        let mut label = self.entry_line(entry);
                        if let Some(summary) = summary {
                            label.push_str(" · ");
                            label.push_str(&summary);
                        }
                        rows.push(Row {
                            label,
                            header,
                            target: Target::Inbox(entry.id.clone()),
                            review,
                            restore: self.recovery_target(entry).is_some(),
                            needs_attention: entry.is_unread(now) && entry.needs_attention(),
                        });
                    }
                }
                rows
            }
            Mode::Live => {
                let activities = agents.activity.activities();
                if !activities.is_empty() && self.waiting_agents_only {
                    empty = "Workflow.NoWaitingAgents";
                }
                activities
                    .into_iter()
                    .filter(|activity| !self.waiting_agents_only || activity.needs_attention())
                    .map(|activity| {
                        let panel = activity
                            .panel_id
                            .as_deref()
                            .and_then(|id| self.panel_caption(id));
                        let title = panel
                            .unwrap_or_else(|| self.locale.get("SessionDialogs.NoPanelAssigned"));
                        Row {
                            label: format!(
                                "{title} · {}",
                                self.locale.get(status_key(activity.signal.status))
                            ),
                            header: None,
                            target: Target::Live(activity.key.clone()),
                            review: false,
                            restore: false,
                            needs_attention: activity.needs_attention(),
                        }
                    })
                    .collect()
            }
        };
        if let Some(card) = &mut self.card {
            card.set_rows(rows, self.locale.get(empty));
        }
    }

    fn panel_caption(&self, id: &str) -> Option<&str> {
        let panel = self
            .session
            .profile
            .groups
            .panels
            .iter()
            .find(|panel| panel.id == id)?;
        Some(if panel.alias.is_empty() {
            &panel.title
        } else {
            &panel.alias
        })
    }

    fn entry_label(&self, entry: &InboxEntry) -> String {
        let label = self.entry_line(entry);
        if let Some(project) = &entry.project_label {
            format!("{project} · {label}")
        } else {
            label
        }
    }

    fn entry_line(&self, entry: &InboxEntry) -> String {
        let panel = entry
            .panel_id
            .as_deref()
            .and_then(|id| self.panel_caption(id));
        let title = panel
            .or(entry.panel_label.as_deref())
            .or_else(|| entry.provider.map(Provider::name))
            .unwrap_or_else(|| self.locale.get("SessionDialogs.NoPanelAssigned"));
        let status = self.locale.get(if entry.status == Status::Waiting {
            "AgentInbox.RequestedInput"
        } else {
            status_key(entry.status)
        });
        format!("{title} · {status}")
    }

    pub(super) fn toggle_agent_card(&mut self, anchor: HWND) -> io::Result<bool> {
        if self.card.take().is_none() {
            if self.agents.is_none() {
                self.set_status(self.locale.get("Workflow.NoAgentActivity").to_owned());
                return Ok(false);
            }
            self.card = Some(AgentCard::open(
                self.window,
                anchor,
                self.dpi,
                self.locale,
                self.waiting_agents_only,
            )?);
            self.refresh_agent_controls();
        }
        Ok(false)
    }

    pub(in crate::desktop) fn card_action(&mut self, action: Action) {
        match action {
            Action::Close => {
                self.card.take();
            }
            Action::SelectionChanged => {
                if let Some(card) = &self.card {
                    card.refresh_entry_actions();
                }
            }
            Action::Cloud => {
                if let Err(error) = self.open_cloud_agents(None) {
                    self.set_status(error.to_string());
                }
            }
            Action::Show(mode) => {
                if let Some(card) = &mut self.card {
                    card.set_mode(mode);
                }
                self.refresh_agent_controls();
            }
            Action::ToggleWaiting => {
                if let Some(card) = self.card.as_ref().filter(|card| card.mode == Mode::Live) {
                    self.waiting_agents_only = card.waiting_only();
                    self.refresh_agent_controls();
                }
            }
            _ => {
                let Some(target) = self.card.as_ref().and_then(AgentCard::selected) else {
                    return;
                };
                match (action, target) {
                    (Action::Open, Target::Inbox(id)) => self.open_inbox_entry(&id),
                    (Action::Open, Target::Live(key)) => self.open_live(&key),
                    (Action::Review, Target::Inbox(id)) => self.review_task(&id),
                    (Action::Restore, Target::Inbox(id)) => self.restore_inbox_window(&id),
                    (Action::Rebind, target) => self.rebind(target),
                    (Action::ToggleRead | Action::Snooze, Target::Inbox(id)) => {
                        if let Some(agents) = &mut self.agents {
                            let now = current_ticks();
                            if action == Action::Snooze {
                                agents.inbox.toggle_snooze(&id, now);
                            } else {
                                let read = agents
                                    .inbox
                                    .recent(now)
                                    .find(|entry| entry.id == id)
                                    .map(|entry| entry.read);
                                if let Some(read) = read {
                                    agents.inbox.mark_read(&id, !read, now);
                                }
                            }
                            agents.flush();
                        }
                        self.refresh_agent_controls();
                    }
                    _ => {}
                }
            }
        }
    }

    fn group_inbox<'a>(
        entries: impl Iterator<Item = &'a InboxEntry>,
        unread_only: bool,
        now: i64,
    ) -> Vec<Vec<&'a InboxEntry>> {
        let mut entries = entries
            .filter(|entry| !unread_only || entry.is_unread(now))
            .collect::<Vec<_>>();
        if unread_only {
            entries.sort_by(|first, second| {
                match (first.needs_attention(), second.needs_attention()) {
                    (true, false) => Ordering::Less,
                    (false, true) => Ordering::Greater,
                    (true, true) => first.received_utc.cmp(&second.received_utc),
                    (false, false) => second.received_utc.cmp(&first.received_utc),
                }
            });
        }
        let mut indexes = HashMap::new();
        let mut groups = Vec::<Vec<_>>::new();
        for entry in entries {
            let index = indexes
                .entry(entry.project_key.as_deref())
                .or_insert_with(|| {
                    groups.push(Vec::new());
                    groups.len() - 1
                });
            groups[*index].push(entry);
        }
        groups
    }

    pub(in crate::desktop) fn tray_message(&mut self, message: u32, parameter: LPARAM) -> bool {
        let action = self
            .tray
            .as_mut()
            .and_then(|tray| tray.message(message, parameter));
        match action {
            Some(TrayAction::Activate(id)) => {
                self.open_inbox_entry(&id);
                true
            }
            Some(TrayAction::HookTest(id)) => {
                self.open_hook_test_notification(&id);
                true
            }
            Some(TrayAction::Cloud(item)) => {
                self.show_workspace();
                if let Err(error) = self.open_cloud_agents(Some(item.as_ref())) {
                    self.set_status(error.to_string());
                }
                true
            }
            Some(TrayAction::Open) => {
                let anchor = self.toolbar[usize::from(AGENTS - 1)].hwnd;
                self.show_workspace();
                if let Err(error) = self.toggle_agent_card(anchor) {
                    self.set_status(error.to_string());
                }
                true
            }
            None => false,
        }
    }

    pub(super) fn configure_tray(&mut self) {
        if self.session.profile.settings.agent_notifications {
            self.tray.get_or_insert_with(|| Tray::new(self.window));
        } else {
            self.tray.take();
        }
    }

    fn open_inbox_entry(&mut self, id: &str) {
        let now = current_ticks();
        let Some(agents) = &self.agents else {
            return;
        };
        let Some(entry) = agents
            .inbox
            .recent(now)
            .find(|entry| entry.id == id)
            .cloned()
        else {
            return;
        };
        let Some(panel) = agents.route(&self.session, &entry) else {
            if entry.provider == Some(Provider::OpenCode) && self.open_opencode_session(&entry.key)
            {
                self.card.take();
                self.set_status(self.locale.get("AgentInbox.OpenCodeRequested").to_owned());
                return;
            }
            self.show_agent_issue("AgentInbox.TargetMissing");
            return;
        };
        self.focus_agent_panel(&panel, &entry.key, Some(id));
    }

    fn recovery_target(&self, entry: &InboxEntry) -> Option<String> {
        let mut roles = self
            .session
            .profile
            .restorable_panels(current_ticks())
            .filter(|role| {
                entry.panel_id.as_ref() == Some(&role.id) || role.hook_sessions.contains(&entry.key)
            })
            .filter(|role| {
                !self.session.live.contains_key(&role.id)
                    || self
                        .conversation_recovery_problem(&role.id, &entry.key)
                        .is_some()
            });
        roles
            .next()
            .filter(|_| roles.next().is_none())
            .map(|role| role.id.clone())
    }

    fn restore_inbox_window(&mut self, id: &str) {
        let role = self.agents.as_ref().and_then(|agents| {
            agents
                .inbox
                .recent(current_ticks())
                .find(|entry| entry.id == id)
                .and_then(|entry| self.recovery_target(entry))
        });
        if let Some(role) = role {
            self.card.take();
            if let Err(error) = self.open_recovery_role(&role) {
                self.set_status(error.to_string());
            }
        } else {
            self.show_agent_issue("AgentInbox.TargetMissing");
        }
    }

    fn open_opencode_session(&self, key: &str) -> bool {
        let current = self
            .agents
            .as_ref()
            .and_then(|agents| agents.activity.activity(key))
            .filter(|activity| activity.signal.provider == Some(Provider::OpenCode))
            .and_then(|activity| activity.signal.conversation_id.as_deref());
        let saved = || {
            self.session
                .profile
                .groups
                .panels
                .iter()
                .flat_map(|panel| &panel.agent_sessions)
                .find(|session| {
                    session["Provider"].as_str() == Some("opencode")
                        && session["Key"].as_str() == Some(key)
                })
                .and_then(|session| session["Id"].as_str())
        };
        let Some(id) = current
            .or_else(saved)
            .and_then(|id| Provider::OpenCode.conversation_id(id))
            .filter(|id| session_key(Provider::OpenCode, id) == key)
        else {
            return false;
        };
        let link = wide(&format!("opencode://session/{id}"));
        // SAFETY: The protocol and route are fixed, the session identifier passes
        // provider validation and the invocation follows an explicit inbox action.
        let launched = unsafe {
            ShellExecuteW(
                self.window,
                w!("open"),
                link.as_ptr(),
                null(),
                null(),
                SW_SHOW,
            )
        };
        launched as isize > 32
    }

    pub(super) fn open_live(&mut self, key: &str) {
        let panel = self
            .agents
            .as_ref()
            .and_then(|agents| agents.activity.activity(key))
            .and_then(|activity| activity.panel_id.clone());
        if let Some(panel) = panel {
            self.focus_agent_panel(&panel, key, None);
        } else {
            self.show_agent_issue("AgentInbox.TargetMissing");
        }
    }

    fn rebind(&mut self, target: Target) {
        let Some(agents) = &self.agents else {
            return;
        };
        let key = match &target {
            Target::Inbox(id) => agents
                .inbox
                .recent(current_ticks())
                .find(|entry| &entry.id == id)
                .map(|entry| entry.key.clone()),
            Target::Live(key) => Some(key.clone()),
        };
        let Some(key) = key.filter(|key| !key.starts_with("panel:")) else {
            return;
        };
        let current_panel = match &target {
            Target::Inbox(id) => agents
                .inbox
                .recent(current_ticks())
                .find(|entry| &entry.id == id)
                .and_then(|entry| agents.route(&self.session, entry)),
            Target::Live(_) => agents
                .activity
                .activity(&key)
                .and_then(|activity| activity.panel_id.clone()),
        };
        if let Some(panel) = current_panel
            && self
                .session
                .profile
                .groups
                .panels
                .iter()
                .any(|role| role.id == panel && role.class_name == "CASCADIA_HOSTING_WINDOW_CLASS")
        {
            if let Err(error) = self.edit_terminal_pane(&panel, &key) {
                self.set_status(error.to_string());
            }
            return;
        }
        let windows: Vec<_> = self
            .session
            .profile
            .groups
            .panels
            .iter()
            .filter(|panel| {
                self.session
                    .live
                    .get(&panel.id)
                    .is_some_and(|handle| self.session.native_alive(*handle))
            })
            .map(|panel| {
                (
                    panel.id.clone(),
                    if panel.alias.is_empty() {
                        panel.title.clone()
                    } else {
                        panel.alias.clone()
                    },
                )
            })
            .collect();
        let anchor = self.toolbar[usize::from(AGENTS - 1)].hwnd;
        if let Some(index) = popup(
            self.window,
            anchor,
            windows.iter().map(|(_, label)| (label.clone(), true)),
        ) && let Some(agents) = &mut self.agents
            && agents.bind(&mut self.session, &key, &windows[index].0)
        {
            match target {
                Target::Inbox(id) => self.open_inbox_entry(&id),
                Target::Live(key) => self.open_live(&key),
            }
        }
    }

    pub(super) fn show_workspace(&self) {
        // SAFETY: The host belongs to this UI thread, and the callback represents an explicit user action.
        unsafe {
            ShowWindow(
                self.window,
                if IsIconic(self.window) != 0 {
                    SW_RESTORE
                } else {
                    SW_SHOW
                },
            );
        }
    }

    fn show_agent_issue(&mut self, key: &str) {
        self.set_status(self.locale.get(key).to_owned());
        self.show_workspace();
        self.sync();
        if self.card.is_none() {
            let anchor = self.toolbar[usize::from(AGENTS - 1)].hwnd;
            if let Err(error) = self.toggle_agent_card(anchor) {
                self.set_status(error.to_string());
            }
        }
    }

    pub(super) fn focus_agent_panel(&mut self, id: &str, key: &str, inbox_id: Option<&str>) {
        self.navigate_to_agent(id, key, inbox_id, None);
    }

    pub(super) fn focus_hook_test_panel(&mut self, id: &str, key: &str, test: &str) {
        self.navigate_to_agent(id, key, None, Some(test));
    }

    fn navigate_to_agent(
        &mut self,
        id: &str,
        key: &str,
        inbox_id: Option<&str>,
        hook_test: Option<&str>,
    ) {
        if let Some(active) = &mut self.agent_activation {
            active.cancelled.store(true, AtomicOrdering::Relaxed);
            let superseded = active.queued.replace(AgentNavigation {
                panel: id.to_owned(),
                key: key.to_owned(),
                inbox_id: inbox_id.map(str::to_owned),
                hook_test: hook_test.map(str::to_owned),
            });
            if let Some(test) = superseded.and_then(|route| route.hook_test)
                && Some(test.as_str()) != hook_test
            {
                self.set_hook_test_state(&test, TestState::TargetUnavailable);
            }
            return;
        }
        if let Some(problem) = self.conversation_recovery_problem(id, key) {
            self.agent_navigation_error(hook_test, problem);
            return;
        }
        let Some(panel) = self
            .session
            .profile
            .groups
            .panels
            .iter()
            .find(|panel| panel.id == id)
        else {
            self.agent_navigation_error(hook_test, "AgentInbox.TargetMissing");
            return;
        };
        let Some(handle) = self.session.live.get(id).copied() else {
            self.agent_navigation_error(hook_test, "AgentInbox.TargetMissing");
            return;
        };
        let workspace = panel.workspace_id.clone();
        let linked = panel.linked;
        let terminal = terminal_route(panel, key);
        let Some(candidate) = self
            .session
            .linked
            .get(&handle)
            .or_else(|| self.session.host.docked_candidate(handle))
            .filter(|candidate| same_panel_window(panel, candidate) && candidate.is_alive())
            .cloned()
        else {
            self.agent_navigation_error(hook_test, "AgentInbox.TargetMissing");
            return;
        };
        self.card.take();
        self.set_status(String::new());
        self.session.select(&workspace);
        self.session.remember_activation(id);
        if self.workspace_is_detached(&workspace) {
            if !self.open_detached_workspace(&workspace, (!linked).then_some((id, handle))) {
                if let Some(test) = hook_test {
                    self.set_hook_test_state(test, TestState::TargetUnavailable);
                }
                return;
            }
            self.update_controls();
        } else {
            self.show_workspace();
            if self.session.zoomed.as_ref().is_some_and(|zoom| zoom != id) {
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
        }
        let request = AgentNavigation {
            panel: id.to_owned(),
            key: key.to_owned(),
            inbox_id: inbox_id.map(str::to_owned),
            hook_test: hook_test.map(str::to_owned),
        };
        let target = AgentTarget {
            window: candidate,
            workspace,
            owner: self.session.host.workspace_host(handle),
            terminal,
        };
        self.start_agent_activation(request, target);
    }

    fn start_agent_activation(&mut self, request: AgentNavigation, target: AgentTarget) {
        if !self.agent_target_is_current(&request, &target)
            || !self.agent_inbox_is_current(&request)
        {
            self.agent_navigation_error(
                request.hook_test.as_deref(),
                "AgentInbox.TargetUnavailable",
            );
            return;
        }
        let previous_foreground = foreground_window();
        // SetForegroundWindow can return before the other input queue activates.
        // Keep the original request and observe the actual foreground on a worker.
        if self.session.activate(target.window.handle).is_err() {
            self.agent_navigation_error(
                request.hook_test.as_deref(),
                "AgentInbox.TargetUnavailable",
            );
            return;
        }
        let deadline = Instant::now() + FOREGROUND_TIMEOUT;
        let (send, result) = mpsc::sync_channel(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancel = Arc::clone(&cancelled);
        let candidate = target.window.clone();
        let route = target.terminal.clone();
        let window = self.window as isize;
        let started = thread::Builder::new()
            .name("windowdock-agent-focus".into())
            .spawn(move || {
                let result = observe_agent_focus(&candidate, &route, &cancel, deadline);
                if send.send(result).is_ok() {
                    // SAFETY: Post a scalar wake-up to the live UI waiting for this result.
                    unsafe { PostMessageW(window as HWND, AGENT_EVENTS, 0, 0) };
                }
            });
        if started.is_err() {
            self.agent_navigation_error(
                request.hook_test.as_deref(),
                "AgentInbox.TargetUnavailable",
            );
        } else {
            self.agent_activation = Some(AgentActivation {
                result,
                request,
                target,
                cancelled,
                previous_foreground,
                queued: None,
            });
        }
    }

    fn agent_navigation_error(&mut self, test: Option<&str>, key: &str) {
        if let Some(test) = test {
            self.set_hook_test_state(test, TestState::TargetUnavailable);
        } else {
            self.show_agent_issue(key);
        }
    }

    pub(super) fn cancel_agent_activation_if_changed(&mut self) {
        if let Some(active) = &self.agent_activation
            && !self.agent_target_is_current(&active.request, &active.target)
        {
            self.cancel_agent_activation();
        }
    }

    pub(super) fn cancel_agent_activation(&mut self) {
        if let Some(active) = &mut self.agent_activation {
            active.cancelled.store(true, AtomicOrdering::Relaxed);
            active.queued = None;
        }
    }

    fn agent_target_is_current(&self, request: &AgentNavigation, target: &AgentTarget) -> bool {
        let session = &self.session;
        let handle = target.window.handle;
        session.profile.settings.selected_workspace == target.workspace
            && session
                .profile
                .settings
                .workspace(&target.workspace)
                .is_some_and(|tab| tab.active_panel_id.as_deref() == Some(request.panel.as_str()))
            && session.live.get(&request.panel) == Some(&handle)
            && session.host.workspace_host(handle) == target.owner
            && session.native_alive(handle)
            && target.window.is_alive()
            && session.profile.groups.panels.iter().any(|panel| {
                panel.id == request.panel
                    && panel.workspace_id == target.workspace
                    && same_panel_window(panel, &target.window)
                    && terminal_route(panel, &request.key) == target.terminal
            })
    }

    fn agent_inbox_is_current(&self, request: &AgentNavigation) -> bool {
        request.inbox_id.as_ref().is_none_or(|id| {
            self.agents
                .as_ref()
                .and_then(|agents| {
                    let entry = agents
                        .inbox
                        .recent(current_ticks())
                        .find(|entry| &entry.id == id && entry.key == request.key)?;
                    agents.route(&self.session, entry)
                })
                .as_deref()
                == Some(request.panel.as_str())
        })
    }

    fn finish_agent_activation(&mut self) {
        let Some(pending) = self.agent_activation.take() else {
            return;
        };
        let result = match pending.result.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => {
                self.agent_activation = Some(pending);
                return;
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(io::Error::other("Agent focus worker stopped"))
            }
        };
        // A terminal worker can still select a pane until its result arrives. Start
        // a superseding request only now so an older click cannot refocus the terminal.
        let current = self.agent_target_is_current(&pending.request, &pending.target);
        if current && let Some(next) = pending.queued {
            if let Some(test) = &pending.request.hook_test
                && Some(test) != next.hook_test.as_ref()
            {
                self.set_hook_test_state(test, TestState::TargetUnavailable);
            }
            self.navigate_to_agent(
                &next.panel,
                &next.key,
                next.inbox_id.as_deref(),
                next.hook_test.as_deref(),
            );
            return;
        }
        if pending.cancelled.load(AtomicOrdering::Relaxed)
            || !current
            || !self.agent_inbox_is_current(&pending.request)
        {
            if let Some(test) = &pending.request.hook_test {
                self.set_hook_test_state(test, TestState::TargetUnavailable);
            }
            return;
        }
        let foreground = foreground_window();
        if foreground != Some(pending.target.window.handle) {
            if let Some(test) = &pending.request.hook_test {
                self.set_hook_test_state(test, TestState::TargetUnavailable);
            } else if result.is_err() && foreground == pending.previous_foreground {
                self.show_agent_issue("AgentInbox.TargetUnavailable");
            }
            return;
        }
        if let Some(test) = &pending.request.hook_test {
            let state = if matches!(result, Ok(true)) {
                self.confirm_agent_open(&pending.request.panel, None);
                TestState::TargetOpened
            } else {
                TestState::TerminalTargetUnavailable
            };
            self.set_hook_test_state(test, state);
            return;
        }
        match result {
            Ok(true) => {
                self.confirm_agent_open(&pending.request.panel, pending.request.inbox_id.as_deref())
            }
            Ok(false) => self.show_agent_issue("AgentInbox.TargetNeedsSetup"),
            Err(_) => self.show_agent_issue("AgentInbox.TargetUnavailable"),
        }
    }

    fn confirm_agent_open(&mut self, panel: &str, inbox_id: Option<&str>) {
        self.start_highlight(panel);
        if let Some(id) = inbox_id
            && let Some(agents) = &mut self.agents
        {
            agents.inbox.confirm_open(id, true, current_ticks());
            agents.flush();
        }
        self.refresh_agent_controls();
    }

    fn start_highlight(&mut self, id: &str) {
        if self.highlight_detached_panel(id) {
            return;
        }
        self.highlight = Some((id.to_owned(), Instant::now()));
        // SAFETY: The short-lived animation timer belongs to the current UI thread's host.
        unsafe {
            SetTimer(self.window, HIGHLIGHT_TIMER, 32, None);
        }
        redraw(self.window);
    }

    pub(in crate::desktop) fn tick_highlight(&mut self) {
        let Some((id, start)) = self.highlight.as_ref() else {
            return;
        };
        if let Some(pane) = self.panes.iter().find(|pane| &pane.id == id) {
            redraw(pane.header.hwnd);
        }
        if start.elapsed() >= HIGHLIGHT_TIME {
            self.highlight = None;
            // SAFETY: This cancels only the animation timer created for the live host.
            unsafe {
                KillTimer(self.window, HIGHLIGHT_TIMER);
            }
        }
        redraw(self.window);
    }

    pub(super) fn highlight_palette(&self, panel_id: &str) -> Palette {
        let mut palette = self.palette;
        let Some((id, start)) = &self.highlight else {
            return palette;
        };
        if id != panel_id {
            return palette;
        }
        let phase = (start.elapsed().as_secs_f32() * 1.75).rem_euclid(3.0);
        let colors: [[u8; 3]; 3] = [[55, 205, 182], [123, 97, 255], [73, 161, 255]];
        let index = phase as usize;
        let fraction = phase.fract();
        let blend = |channel: usize| {
            let first = f32::from(colors[index][channel]);
            let next = f32::from(colors[(index + 1) % colors.len()][channel]);
            (first + (next - first) * fraction) as u8
        };
        palette.border = u32::from_le_bytes([blend(0), blend(1), blend(2), 0]);
        palette.focus = palette.border;
        palette
    }
}

fn same_panel_window(panel: &SavedPanel, window: &WindowCandidate) -> bool {
    panel.handle == window.handle.0 as i64
        && panel.process_id == window.process_id
        && u64::try_from(panel.process_start_ticks).ok() == Some(window.process_start_ticks)
        && panel.class_name == window.class_name
}

fn terminal_route(panel: &SavedPanel, key: &str) -> TerminalRoute {
    if panel.class_name != "CASCADIA_HOSTING_WINDOW_CLASS" || key.starts_with("panel:") {
        return TerminalRoute::Window;
    }
    panel
        .terminal_targets
        .iter()
        .find(|target| target["Key"].as_str() == Some(key))
        .and_then(|target| {
            let tab = target["Tab"].as_str()?.to_owned();
            let index = u32::try_from(target["Pane"].as_u64().unwrap_or_default()).ok()?;
            Some(TerminalRoute::Pane { tab, index })
        })
        .unwrap_or(TerminalRoute::SinglePane)
}

fn observe_agent_focus(
    candidate: &WindowCandidate,
    route: &TerminalRoute,
    cancelled: &AtomicBool,
    deadline: Instant,
) -> io::Result<bool> {
    wait_for_foreground(deadline, || {
        if cancelled.load(AtomicOrdering::Relaxed) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Agent focus was cancelled.",
            ));
        }
        if !candidate.is_alive() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "The agent window is no longer available.",
            ));
        }
        Ok(foreground_window() == Some(candidate.handle))
    })?;
    if cancelled.load(AtomicOrdering::Relaxed) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "Agent focus was cancelled.",
        ));
    }
    let terminal = || {
        TerminalWindow::verify(
            candidate.handle,
            candidate.process_id,
            candidate.process_start_ticks,
        )
    };
    match route {
        TerminalRoute::Window => Ok(true),
        TerminalRoute::SinglePane => terminal_single_pane(&terminal()?),
        TerminalRoute::Pane { tab, index } => {
            focus_terminal_pane(&terminal()?, tab, *index).map(|()| true)
        }
    }
}

fn wait_for_foreground(
    deadline: Instant,
    mut observed: impl FnMut() -> io::Result<bool>,
) -> io::Result<()> {
    while Instant::now() < deadline {
        if observed()? {
            return Ok(());
        }
        thread::sleep(FOREGROUND_POLL.min(deadline.saturating_duration_since(Instant::now())));
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        "The agent window did not become the foreground.",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_for_a_delayed_foreground_change() {
        let mut observations = 0;
        wait_for_foreground(Instant::now() + FOREGROUND_TIMEOUT, || {
            observations += 1;
            Ok(observations == 2)
        })
        .unwrap();
        assert_eq!(observations, 2);
    }

    #[test]
    fn rejects_a_destroyed_or_cancelled_window_without_using_the_rest_of_the_timeout() {
        for error in [io::ErrorKind::NotFound, io::ErrorKind::Interrupted] {
            let mut observations = 0;
            let result = wait_for_foreground(Instant::now() + FOREGROUND_TIMEOUT, || {
                observations += 1;
                Err(error.into())
            });
            assert_eq!(result.unwrap_err().kind(), error);
            assert_eq!(observations, 1);
        }
    }

    #[test]
    fn an_expired_foreground_request_cannot_be_confirmed() {
        let result = wait_for_foreground(Instant::now(), || {
            panic!("expired focus request must not be observed again");
        });
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
    }
}
