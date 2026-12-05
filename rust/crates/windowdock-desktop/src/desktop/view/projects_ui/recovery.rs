use std::{collections::HashSet, io, path::Path};

use windowdock_agent::{ResumeExpectation, SavedAgentSession, valid_session_key};
use windowdock_l10n::Locale;
use windowdock_profile::{SavedPanel, new_id, now_utc_ticks};
use windowdock_projects::{
    LaunchContext, ProjectCommand, ProjectProfile, ProjectState, RecoveryShortcut, ResumeChoice,
    ShortcutState, find_shortcut, prepare_launch, read_projects, read_shortcuts,
    saved_conversations, shortcut_plan, write_shortcuts,
};
use windows_sys::Win32::Foundation::HWND;

use super::{ConversationCheck, Desktop, JobKey, command_key, observe_window};
use crate::desktop::ui::popup;
use crate::desktop::view::terminal_ui::{LayoutReopen, TERMINAL};

mod dialog;

#[derive(Clone, Debug)]
pub(super) struct Report {
    pub(super) key: &'static str,
    detail: String,
}

impl Report {
    pub(super) fn new(key: &'static str) -> Self {
        Self {
            key,
            detail: String::new(),
        }
    }

    fn with_detail(key: &'static str, detail: String) -> Self {
        Self { key, detail }
    }

    fn describe(&self, locale: Locale) -> String {
        if self.key == "RecoveryReport.SeveralMatches" {
            return locale.get(self.key).replace("{0}", &self.detail);
        }
        if self.detail.is_empty() {
            locale.get(self.key).to_owned()
        } else {
            format!("{} · {}", locale.get(self.key), self.detail)
        }
    }
}

pub(super) struct QueuedShortcut {
    role: String,
    shortcut: RecoveryShortcut,
    startup: bool,
}

impl Desktop {
    pub(in crate::desktop::view) fn pending_menu(&mut self, _anchor: HWND) -> io::Result<bool> {
        dialog::show_recovery(self, None)
    }

    pub(in crate::desktop::view) fn open_recovery_role(&mut self, id: &str) -> io::Result<bool> {
        dialog::show_recovery(self, Some(id))
    }

    pub(in crate::desktop::view) fn conversation_recovery_problem(
        &self,
        id: &str,
        key: &str,
    ) -> Option<&'static str> {
        let problem = self.projects.reports.get(id)?.key;
        if self
            .projects
            .resumes
            .get(id)
            .is_some_and(|check| check.expectation.expected.key == key)
            || problem == "RecoveryReport.ResumeSelectionNeeded"
                && self.session.profile.groups.panels.iter().any(|panel| {
                    panel.id == id && panel.hook_sessions.iter().any(|bound| bound == key)
                })
        {
            return Some(problem);
        }
        None
    }

    pub(in crate::desktop::view) fn restore_available_windows(&mut self) -> io::Result<bool> {
        let frame = self.session.checkpoint(
            self.locale
                .get("MainWindowCommands.RestoreAvailableWindows"),
        );
        let attached = self.reconnect_saved_windows()?;
        if attached > 0 {
            self.session.record(frame);
        }
        let pending = self
            .session
            .profile
            .restorable_panels(now_utc_ticks())
            .filter(|role| !self.session.live.contains_key(&role.id))
            .count();
        self.set_status(
            self.locale
                .get("Recovery.RestoreSummary")
                .replace("{0}", &attached.to_string())
                .replace("{1}", &pending.to_string()),
        );
        Ok(attached > 0)
    }

    pub(in crate::desktop) fn reconnect_saved_windows(&mut self) -> io::Result<usize> {
        self.reconnect_saved_scoped(None)
    }

    fn reconnect_saved_scoped(&mut self, only: Option<&HashSet<String>>) -> io::Result<usize> {
        let projects = read_projects(&self.session.profile).map_err(io::Error::other)?;
        let candidates = self.session.catalog_including_minimized(true)?;
        let mut attached = 0;
        for matched in self
            .session
            .saved_window_matches(&candidates)?
            .into_iter()
            .filter(|matched| only.is_none_or(|roles| roles.contains(&matched.id)))
        {
            let role = self.saved_role(&matched.id)?;
            if self.recovering_role(&role) {
                continue;
            }
            if self
                .session
                .available_slot(&role.workspace_id, Some(role.order))
                .is_none()
            {
                self.projects
                    .reports
                    .insert(role.id, Report::new("RecoveryReport.TabFull"));
            } else if let Some(window) = matched.candidate {
                match self.session.attach_saved(&role.id, window) {
                    Ok(()) => {
                        attached += 1;
                        let command = project_command(&projects, &role).map(|(_, command)| command);
                        self.observe_reattached(&role, command, "RecoveryReport.LiveAttached");
                    }
                    Err(error) => {
                        self.projects.reports.insert(
                            role.id,
                            Report::with_detail("RecoveryReport.AttachFailed", error.to_string()),
                        );
                    }
                }
            } else if matched.count > 0 {
                self.projects.reports.insert(
                    role.id,
                    Report::with_detail("RecoveryReport.SeveralMatches", matched.count.to_string()),
                );
            }
        }
        Ok(attached)
    }

    pub(in crate::desktop::view) fn pending_terminal_layout_roles(
        &self,
        only: Option<&HashSet<String>>,
    ) -> io::Result<HashSet<String>> {
        let profile = &self.session.profile;
        if !profile.settings.reopen_terminal {
            return Ok(HashSet::new());
        }
        let projects = read_projects(profile).map_err(io::Error::other)?;
        let shortcuts = read_shortcuts(profile).map_err(io::Error::other)?;
        let pending = profile
            .restorable_panels(now_utc_ticks())
            .filter(|role| !self.session.live.contains_key(&role.id));
        Ok(terminal_layout_roles(pending, &projects, &shortcuts, only))
    }

    pub(in crate::desktop::view) fn mark_terminal_layout_starting(
        &mut self,
        roles: &HashSet<String>,
    ) {
        for id in roles {
            self.projects
                .reports
                .insert(id.clone(), Report::new("RecoveryReport.TerminalStarting"));
        }
    }

    pub(in crate::desktop::view) fn finish_terminal_layout_recovery(
        &mut self,
        requested: HashSet<String>,
        manual: bool,
        result: io::Result<LayoutReopen>,
    ) -> io::Result<()> {
        let roles = self.pending_terminal_layout_roles(Some(&requested))?;
        self.projects.reports.retain(|id, report| {
            report.key != "RecoveryReport.TerminalStarting"
                || !requested.contains(id)
                || roles.contains(id)
        });
        let result = result.and_then(|outcome| {
            if !roles.is_empty() {
                let frame = manual.then(|| {
                    self.session
                        .checkpoint(self.locale.get("RecoveryReport.RestoreAll"))
                });
                if self.reconnect_saved_scoped(Some(&roles))? > 0 {
                    if let Some(frame) = frame {
                        self.session.record(frame);
                    }
                    self.update_controls();
                }
            }
            Ok(outcome)
        });
        let report = match &result {
            Ok(LayoutReopen::AlreadyRunning) => Report::new("RecoveryReport.NoMatch"),
            Ok(LayoutReopen::Requested) => Report::new("RecoveryReport.TerminalTimedOut"),
            Err(error) => Report::with_detail("RecoveryReport.TerminalFailed", error.to_string()),
        };
        for id in roles {
            if let Some(current) = self.projects.reports.get_mut(&id)
                && current.key == "RecoveryReport.TerminalStarting"
            {
                *current = report.clone();
            }
        }
        result.map(|_| ())
    }

    pub(in crate::desktop::view) fn panel_recovery_shortcut(
        &mut self,
        id: &str,
    ) -> io::Result<bool> {
        let panel = self.saved_role(id)?;
        self.edit_recovery_shortcut(self.window, &panel)
    }

    pub(in crate::desktop::view) fn link_project_role(
        &mut self,
        anchor: HWND,
        id: &str,
    ) -> io::Result<bool> {
        let projects = read_projects(&self.session.profile).map_err(io::Error::other)?;
        let mut roles = Vec::new();
        let panel = self.saved_role(id)?;
        for project in &projects {
            for command in &project.commands {
                if command.executable.trim().is_empty() {
                    continue;
                }
                let taken = self
                    .projects
                    .jobs
                    .contains_key(&command_key(project, &command.id))
                    || self.session.live_panels().any(|other| {
                        other.id != id
                            && other.project_id.as_ref() == Some(&project.id)
                            && other.command_id.as_ref() == Some(&command.id)
                    });
                roles.push((project, command, taken));
            }
        }
        let rows = roles.iter().map(|(project, command, taken)| {
            let check = if panel.project_id.as_ref() == Some(&project.id)
                && panel.command_id.as_ref() == Some(&command.id)
            {
                "✓ "
            } else {
                ""
            };
            (
                format!("{check}{} · {}", project.name, command.name),
                !taken,
            )
        });
        let Some(index) = popup(self.window, anchor, rows) else {
            return Ok(false);
        };
        let frame = self
            .session
            .checkpoint(self.locale.get("Workflow.LinkProjectRole"));
        if let Some((project, command, false)) = roles.get(index) {
            let older = self
                .session
                .profile
                .groups
                .panels
                .iter()
                .find(|saved| {
                    saved.id != id
                        && !self.session.live.contains_key(&saved.id)
                        && saved.project_id.as_ref() == Some(&project.id)
                        && saved.command_id.as_ref() == Some(&command.id)
                })
                .cloned();
            if let Some(older) = older {
                self.bind_docked_role(&older, id, "RecoveryReport.ManualAttached")?;
                self.session.select(&older.workspace_id);
            } else {
                self.associate_project_role(id, project, command);
            }
            self.projects
                .attempts
                .remove(&command_key(project, &command.id));
        } else {
            return Ok(false);
        }
        self.session.record(frame);
        Ok(true)
    }

    pub(super) fn note_recovered(
        &mut self,
        id: &str,
        key: &'static str,
        resume: Option<ResumeExpectation>,
    ) {
        self.projects.attempts.remove(&JobKey::Shortcut(id.into()));
        if let Some((project, command)) = self
            .session
            .profile
            .groups
            .panels
            .iter()
            .find(|panel| panel.id == id)
            .and_then(|panel| panel.project_id.as_ref().zip(panel.command_id.as_ref()))
        {
            self.projects.attempts.remove(&JobKey::Command {
                project: project.clone(),
                command: command.clone(),
            });
        }
        self.projects.resumes.remove(id);
        let key = if let Some(expectation) = resume {
            self.projects
                .resumes
                .insert(id.into(), ConversationCheck::new(expectation));
            "RecoveryReport.ResumeWaiting"
        } else {
            key
        };
        self.projects.reports.insert(id.into(), Report::new(key));
        self.set_status(self.locale.get(key).to_owned());
    }

    pub(super) fn observe_reattached(
        &mut self,
        saved: &SavedPanel,
        command: Option<&ProjectCommand>,
        attached: &'static str,
    ) {
        let expects = self.session.profile.settings.remember_agent_sessions
            && (!saved.agent_sessions.is_empty()
                || command.is_some_and(|command| {
                    command.resume_session_key.is_some()
                        || command.resume_arguments.contains("{sessionId}")
                }));
        let selected = command.and_then(|command| command.resume_session_key.as_deref());
        let expected = if expects {
            let mut candidates = recovery_conversations(saved, command)
                .into_iter()
                .filter(|session| selected.is_none_or(|key| session.key == key));
            candidates.next().filter(|_| candidates.next().is_none())
        } else {
            None
        };
        let expectation = expected.and_then(|expected| {
            let panel = self
                .session
                .profile
                .groups
                .panels
                .iter()
                .find(|panel| panel.id == saved.id)?;
            let original = saved.handle == panel.handle
                && saved.process_id == panel.process_id
                && saved.process_start_ticks > 0
                && saved.process_start_ticks == panel.process_start_ticks;
            Some(ResumeExpectation {
                expected,
                started_utc: if panel.process_start_ticks > 0 {
                    panel.process_start_ticks
                } else {
                    now_utc_ticks()
                },
                launch_token: saved
                    .agent_id
                    .as_ref()
                    .filter(|token| original && !token.is_empty())
                    .cloned(),
                is_resume_launch: false,
            })
        });
        let key = if expects && expectation.is_none() {
            "RecoveryReport.ResumeSelectionNeeded"
        } else {
            attached
        };
        self.note_recovered(&saved.id, key, expectation);
    }

    pub(super) fn schedule_startup_shortcuts(
        &mut self,
        projects: &[ProjectProfile],
    ) -> io::Result<()> {
        let shortcuts = read_shortcuts(&self.session.profile).map_err(io::Error::other)?;
        let roles = self
            .session
            .profile
            .restorable_panels(now_utc_ticks())
            .filter(|panel| !self.session.live.contains_key(&panel.id))
            .cloned()
            .collect::<Vec<_>>();
        for role in &roles {
            if let Some((project, _)) = project_command(projects, role) {
                if !project.restore_on_startup {
                    self.projects
                        .reports
                        .insert(role.id.clone(), Report::new("RecoveryReport.ProjectManual"));
                }
            } else if let Some(shortcut) = find_shortcut(role, &shortcuts) {
                if shortcut.reopen_on_startup {
                    self.schedule_shortcut(role, shortcut.clone(), true);
                } else {
                    self.projects.reports.insert(
                        role.id.clone(),
                        Report::new("RecoveryReport.ShortcutManual"),
                    );
                }
            } else if role.recovery_shortcut_id.is_some() {
                self.projects.reports.insert(
                    role.id.clone(),
                    Report::new("RecoveryReport.ShortcutUnavailable"),
                );
            }
        }
        self.advance_shortcut_queue();
        Ok(())
    }

    fn restore_saved(&mut self, only: Option<&str>) -> io::Result<bool> {
        let projects = read_projects(&self.session.profile).map_err(io::Error::other)?;
        let shortcuts = read_shortcuts(&self.session.profile).map_err(io::Error::other)?;
        let candidates = self.session.catalog_including_minimized(true)?;
        let ids = self.session.saved_window_matches(&candidates)?;
        let mut attached = 0;
        let mut reopen_terminal = HashSet::new();
        let frame = self
            .session
            .checkpoint(self.locale.get("RecoveryReport.RestoreAll"));
        for found in ids
            .into_iter()
            .filter(|matched| only.is_none_or(|id| id == matched.id))
        {
            let role = self.saved_role(&found.id)?;
            if self.recovering_role(&role) {
                continue;
            }
            if self
                .session
                .available_slot(&role.workspace_id, Some(role.order))
                .is_none()
            {
                self.projects
                    .reports
                    .insert(role.id, Report::new("RecoveryReport.TabFull"));
                continue;
            }
            let linked = project_command(&projects, &role);
            if let Some(candidate) = found.candidate {
                match self.session.attach_saved(&role.id, candidate) {
                    Ok(()) => {
                        attached += 1;
                        self.observe_reattached(
                            &role,
                            linked.map(|(_, command)| command),
                            "RecoveryReport.LiveAttached",
                        );
                        self.projects
                            .attempts
                            .remove(&JobKey::Shortcut(role.id.clone()));
                    }
                    Err(error) => {
                        self.projects.reports.insert(
                            role.id,
                            Report::with_detail("RecoveryReport.AttachFailed", error.to_string()),
                        );
                    }
                }
            } else if found.count > 0 {
                self.projects.reports.insert(
                    role.id,
                    Report::with_detail("RecoveryReport.SeveralMatches", found.count.to_string()),
                );
            } else if let Some((project, command)) = linked {
                let choice = if self.session.profile.settings.remember_agent_sessions {
                    ResumeChoice::Configured
                } else {
                    ResumeChoice::Normal
                };
                let open = self
                    .plan_project(project, &self.session.catalog_including_minimized(true)?)?
                    .into_iter()
                    .find(|possible| possible.command_id == command.id);
                if let Some(open) = open {
                    if open.state == ProjectState::Connect
                        && open.saved_role_id.as_ref() == Some(&role.id)
                    {
                        match self.execute_project_role(
                            project,
                            &open,
                            &self.session.catalog_including_minimized(true)?,
                            choice.clone(),
                        ) {
                            Ok(true) => attached += 1,
                            Ok(false) => {}
                            Err(error) => {
                                self.projects.reports.insert(
                                    role.id,
                                    Report::with_detail(
                                        "RecoveryReport.AttachFailed",
                                        error.to_string(),
                                    ),
                                );
                            }
                        }
                        continue;
                    }
                    if matches!(open.state, ProjectState::Open | ProjectState::Ambiguous)
                        || open.saved_role_id.as_ref() != Some(&role.id)
                    {
                        self.projects.reports.insert(
                            role.id,
                            Report::with_detail(
                                "RecoveryReport.SeveralMatches",
                                open.candidate_count.max(1).to_string(),
                            ),
                        );
                        continue;
                    }
                }
                if let Err(error) = self.launch_saved_role(project, command, &role, choice, false) {
                    let state = if choice_needs_conversation(command, &role)
                        && self.session.profile.settings.remember_agent_sessions
                    {
                        "RecoveryReport.ResumeSelectionNeeded"
                    } else {
                        "RecoveryReport.ProjectFailed"
                    };
                    self.projects
                        .reports
                        .insert(role.id, Report::with_detail(state, error.to_string()));
                }
            } else if let Some(shortcut) = find_shortcut(&role, &shortcuts) {
                self.schedule_shortcut(&role, shortcut.clone(), false);
            } else if role.recovery_shortcut_id.is_some() {
                self.projects
                    .reports
                    .insert(role.id, Report::new("RecoveryReport.ShortcutUnavailable"));
            } else if self.session.profile.settings.reopen_terminal && role.class_name == TERMINAL {
                reopen_terminal.insert(role.id);
            } else {
                self.projects
                    .reports
                    .insert(role.id, Report::new("RecoveryReport.NoMatch"));
            }
        }
        self.advance_shortcut_queue();
        if attached > 0 {
            self.session.record(frame);
        }
        if !reopen_terminal.is_empty() {
            self.start_terminal_layout_recovery(reopen_terminal, true)?;
        }
        let pending = self
            .session
            .profile
            .restorable_panels(now_utc_ticks())
            .filter(|role| !self.session.live.contains_key(&role.id))
            .count();
        self.set_status(
            self.locale
                .get("Recovery.RestoreSummary")
                .replace("{0}", &attached.to_string())
                .replace("{1}", &pending.to_string()),
        );
        Ok(attached > 0)
    }

    fn schedule_shortcut(&mut self, role: &SavedPanel, shortcut: RecoveryShortcut, startup: bool) {
        self.projects
            .attempts
            .remove(&JobKey::Shortcut(role.id.clone()));
        self.projects.reports.insert(
            role.id.clone(),
            Report::new("RecoveryReport.ShortcutStarting"),
        );
        self.projects.queued_shortcuts.push_back(QueuedShortcut {
            role: role.id.clone(),
            shortcut,
            startup,
        });
    }

    pub(super) fn advance_shortcut_queue(&mut self) {
        if let Some(active) = &self.projects.active_shortcut {
            let key = JobKey::Shortcut(active.role.clone());
            if self.projects.jobs.contains_key(&key) {
                return;
            }
            if self.projects.attempts.contains_key(&key) {
                let same = |other: &QueuedShortcut| {
                    other
                        .shortcut
                        .path
                        .eq_ignore_ascii_case(&active.shortcut.path)
                };
                for other in self
                    .projects
                    .queued_shortcuts
                    .iter()
                    .filter(|other| same(other))
                {
                    self.projects.reports.insert(
                        other.role.clone(),
                        Report::new("RecoveryReport.ShortcutBusy"),
                    );
                }
                self.projects.queued_shortcuts.retain(|other| !same(other));
            } else {
                self.projects.past.remove(&key);
            }
            self.projects.active_shortcut = None;
        }
        while let Some(next) = self.projects.queued_shortcuts.pop_front() {
            let Ok(role) = self.saved_role(&next.role) else {
                continue;
            };
            if self.session.live.contains_key(&role.id) {
                continue;
            }
            if self
                .session
                .available_slot(&role.workspace_id, Some(role.order))
                .is_none()
            {
                self.projects
                    .reports
                    .insert(role.id, Report::new("RecoveryReport.TabFull"));
                continue;
            }
            let candidates = match self.session.catalog_including_minimized(true) {
                Ok(candidates) => candidates,
                Err(error) => {
                    self.projects.reports.insert(
                        role.id,
                        Report::with_detail("RecoveryReport.Unavailable", error.to_string()),
                    );
                    continue;
                }
            };
            let windows = candidates.iter().map(observe_window).collect::<Vec<_>>();
            let previous = self
                .projects
                .past
                .get(&JobKey::Shortcut(role.id.clone()))
                .copied();
            let state = shortcut_plan(&next.shortcut, &windows, next.startup, previous);
            let report = match state {
                ShortcutState::Ready => match self.queue_shortcut(
                    &role.id,
                    next.shortcut.clone(),
                    &candidates,
                    next.startup,
                ) {
                    Ok(()) => {
                        self.projects.active_shortcut = Some(next);
                        return;
                    }
                    Err(error) => {
                        Report::with_detail("RecoveryReport.ShortcutFailed", error.to_string())
                    }
                },
                ShortcutState::Busy => Report::new("RecoveryReport.ShortcutBusy"),
                ShortcutState::Unavailable => Report::new("RecoveryReport.ShortcutUnavailable"),
                ShortcutState::Manual => Report::new("RecoveryReport.ShortcutManual"),
                ShortcutState::Ambiguous(count) => {
                    Report::with_detail("RecoveryReport.SeveralMatches", count.to_string())
                }
            };
            self.projects.reports.insert(role.id, report);
        }
    }

    fn recovering_role(&self, role: &SavedPanel) -> bool {
        self.terminal_ui.reopening_role(&role.id)
            || self
                .projects
                .jobs
                .contains_key(&JobKey::Shortcut(role.id.clone()))
            || self
                .projects
                .queued_shortcuts
                .iter()
                .any(|shortcut| shortcut.role == role.id)
            || role
                .project_id
                .as_ref()
                .zip(role.command_id.as_ref())
                .is_some_and(|(project, command)| {
                    self.projects.jobs.contains_key(&JobKey::Command {
                        project: project.clone(),
                        command: command.clone(),
                    })
                })
    }

    fn launch_saved_role(
        &mut self,
        project: &ProjectProfile,
        command: &ProjectCommand,
        role: &SavedPanel,
        choice: ResumeChoice,
        user_choice: bool,
    ) -> io::Result<()> {
        if self.recovering_role(role) {
            return Ok(());
        }
        let live = self
            .session
            .live
            .get(&role.id)
            .map(|handle| handle.0 as i64);
        if live.is_some() && !user_choice {
            return Ok(());
        }
        let mut context = LaunchContext::new(std::env::current_exe()?, self.session.path())?;
        context.workspace_id = Some(role.workspace_id.clone());
        context.previous_windows = self
            .session
            .catalog_including_minimized(true)?
            .iter()
            .map(|candidate| candidate.handle.0 as i64)
            .chain(self.session.live.values().map(|handle| handle.0 as i64))
            .collect();
        let prepared = prepare_launch(project, command, &context, Some(role), choice)?;
        let key = command_key(project, &command.id);
        if user_choice && live.is_some() {
            self.projects.past.remove(&key);
        }
        self.queue_command(key, prepared, live)?;
        self.projects.resumes.remove(&role.id);
        self.projects.reports.insert(
            role.id.clone(),
            Report::new("RecoveryReport.ProjectStarting"),
        );
        Ok(())
    }

    pub(super) fn saved_role(&self, id: &str) -> io::Result<SavedPanel> {
        self.session
            .profile
            .groups
            .panels
            .iter()
            .find(|panel| panel.id == id)
            .cloned()
            .ok_or_else(|| io::Error::other(self.locale.get("AgentInbox.TargetMissing").to_owned()))
    }

    pub(super) fn bind_docked_role(
        &mut self,
        role: &SavedPanel,
        current: &str,
        attached: &'static str,
    ) -> io::Result<()> {
        let current_record = self.saved_role(current)?;
        if current_record.project_id.is_some()
            && (current_record.project_id != role.project_id
                || current_record.command_id != role.command_id)
        {
            return Err(io::Error::other(
                self.locale.get("Workflow.RoleAlreadyUsed").to_owned(),
            ));
        }
        self.session.bind_saved_panel(&role.id, current)?;
        if let Some(agents) = &mut self.agents {
            agents.activity.detach_panel(current);
            for key in &current_record.hook_sessions {
                agents.bind(&mut self.session, key, &role.id);
            }
        }
        self.projects.reports.remove(current);
        self.projects.resumes.remove(current);
        let projects = read_projects(&self.session.profile).map_err(io::Error::other)?;
        self.observe_reattached(
            role,
            project_command(&projects, role).map(|(_, command)| command),
            attached,
        );
        Ok(())
    }

    fn edit_recovery_shortcut(&mut self, owner: HWND, role: &SavedPanel) -> io::Result<bool> {
        let mut shortcuts = read_shortcuts(&self.session.profile).map_err(io::Error::other)?;
        let previous = find_shortcut(role, &shortcuts);
        let Some(updated) = dialog::edit_shortcut(owner, self.locale, role, previous)? else {
            return Ok(false);
        };
        if previous == updated.as_ref() {
            return Ok(false);
        }
        let old_id = previous.map(|shortcut| shortcut.id.clone());
        let old_path = previous.map(|shortcut| shortcut.path.clone());
        let new_id = updated.as_ref().map(|shortcut| shortcut.id.clone());
        let affected = self
            .session
            .profile
            .groups
            .panels
            .iter()
            .filter(|panel| {
                panel.id == role.id
                    || previous.is_some() && find_shortcut(panel, &shortcuts) == previous
            })
            .map(|panel| panel.id.clone())
            .collect::<std::collections::HashSet<_>>();
        if let Some(id) = &old_id {
            shortcuts.retain(|shortcut| &shortcut.id != id);
        }
        shortcuts.extend(updated);
        write_shortcuts(&mut self.session.profile, &shortcuts).map_err(io::Error::other)?;
        for panel in &mut self.session.profile.groups.panels {
            if affected.contains(&panel.id) {
                if panel.id == role.id || old_id.is_some() && panel.recovery_shortcut_id == old_id {
                    panel.recovery_shortcut_id.clone_from(&new_id);
                }
                self.projects.reports.remove(&panel.id);
                let key = JobKey::Shortcut(panel.id.clone());
                self.projects.attempts.remove(&key);
                if old_path.as_ref()
                    != find_shortcut(panel, &shortcuts).map(|shortcut| &shortcut.path)
                {
                    self.projects.past.remove(&key);
                }
            }
        }
        self.session.changed();
        self.session.save()?;
        Ok(true)
    }

    pub(super) fn associate_project_role(
        &mut self,
        id: &str,
        project: &ProjectProfile,
        command: &ProjectCommand,
    ) {
        if let Some(panel) = self
            .session
            .profile
            .groups
            .panels
            .iter_mut()
            .find(|panel| panel.id == id)
        {
            panel.project_id = Some(project.id.clone());
            panel.command_id = Some(command.id.clone());
            if panel.alias.trim().is_empty() {
                panel.alias.clone_from(&command.name);
            }
            if !command.directory.trim().is_empty() {
                panel.project_directory = Some(command.directory.clone());
            }
            self.session.changed();
        }
    }
}

fn terminal_layout_roles<'a>(
    pending: impl Iterator<Item = &'a SavedPanel>,
    projects: &[ProjectProfile],
    shortcuts: &[RecoveryShortcut],
    only: Option<&HashSet<String>>,
) -> HashSet<String> {
    pending
        .filter(|role| {
            role.class_name == TERMINAL
                && only.is_none_or(|roles| roles.contains(&role.id))
                && role.recovery_shortcut_id.is_none()
                && project_command(projects, role).is_none()
                && find_shortcut(role, shortcuts).is_none()
        })
        .map(|role| role.id.clone())
        .collect()
}

pub(super) fn project_command<'a>(
    projects: &'a [ProjectProfile],
    role: &SavedPanel,
) -> Option<(&'a ProjectProfile, &'a ProjectCommand)> {
    let project = projects
        .iter()
        .find(|project| Some(&project.id) == role.project_id.as_ref())?;
    let command = project.commands.iter().find(|command| {
        Some(&command.id) == role.command_id.as_ref() && !command.executable.trim().is_empty()
    })?;
    Some((project, command))
}

fn choice_needs_conversation(command: &ProjectCommand, saved: &SavedPanel) -> bool {
    !saved.agent_sessions.is_empty()
        || command.resume_session_key.is_some()
        || command.resume_arguments.contains("{sessionId}")
}

fn recovery_conversations(
    saved: &SavedPanel,
    command: Option<&ProjectCommand>,
) -> Vec<SavedAgentSession> {
    if let Some(command) = command {
        return saved_conversations(command, saved);
    }
    let mut keys = std::collections::HashSet::new();
    saved
        .agent_sessions
        .iter()
        .filter_map(|value| {
            let session = serde_json::from_value::<SavedAgentSession>(value.clone()).ok()?;
            (session.provider.conversation_id(&session.id).is_some()
                && valid_session_key(&session.key, session.provider)
                && Path::new(&session.directory).is_absolute()
                && keys.insert(session.key.clone()))
            .then_some(session)
        })
        .collect()
}

fn new_shortcut(role: &SavedPanel) -> RecoveryShortcut {
    RecoveryShortcut {
        id: new_id(),
        process_name: role.process_name.clone(),
        class_name: role.class_name.clone(),
        executable_path: role.executable_path.clone(),
        reopen_on_startup: true,
        ..RecoveryShortcut::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_layout_reopen_respects_manual_scope_and_dedicated_launchers() {
        let terminal = SavedPanel {
            id: "selected".into(),
            class_name: TERMINAL.into(),
            process_name: "WindowsTerminal".into(),
            ..SavedPanel::default()
        };
        let other_terminal = SavedPanel {
            id: "other".into(),
            ..terminal.clone()
        };
        let private = SavedPanel {
            id: "private".into(),
            executable_path: Some(r"C:\fixtures\private\WindowsTerminal.exe".into()),
            ..terminal.clone()
        };
        let missing_shortcut = SavedPanel {
            id: "missing shortcut".into(),
            recovery_shortcut_id: Some("lost".into()),
            ..terminal.clone()
        };
        let configured_shortcut = RecoveryShortcut {
            id: "legacy".into(),
            path: r"C:\fixtures\private.lnk".into(),
            executable_path: private.executable_path.clone(),
            process_name: private.process_name.clone(),
            class_name: private.class_name.clone(),
            ..RecoveryShortcut::default()
        };
        let command = ProjectCommand {
            executable: "wt.exe".into(),
            ..ProjectCommand::new()
        };
        let project = ProjectProfile {
            commands: vec![command.clone()],
            ..ProjectProfile::new("workspace")
        };
        let project_terminal = SavedPanel {
            id: "project".into(),
            project_id: Some(project.id.clone()),
            command_id: Some(command.id),
            ..terminal.clone()
        };
        let unrelated = SavedPanel {
            id: "editor".into(),
            class_name: "EditorClass".into(),
            ..terminal.clone()
        };
        let panels = [
            terminal,
            other_terminal,
            private,
            project_terminal,
            unrelated,
            missing_shortcut,
        ];
        let projects = [project];
        let shortcuts = [configured_shortcut];
        let selected = HashSet::from([
            "selected".to_owned(),
            "private".to_owned(),
            "project".to_owned(),
            "missing shortcut".to_owned(),
        ]);

        assert_eq!(
            terminal_layout_roles(panels.iter(), &projects, &shortcuts, Some(&selected)),
            HashSet::from(["selected".to_owned()])
        );
        assert_eq!(
            terminal_layout_roles(panels.iter(), &projects, &shortcuts, None),
            HashSet::from(["selected".to_owned(), "other".to_owned()])
        );
    }
}
