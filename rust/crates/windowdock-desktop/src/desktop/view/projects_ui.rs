use std::{
    collections::{HashMap, HashSet},
    io,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use windowdock_agent::{HookProcess, ResumeExpectation, ResumeVerdict, WindowIdentity};
use windowdock_projects::{
    LaunchContext, LaunchMatch, PreparedLaunch, ProcessIdentity, ProjectProfile, ProjectState,
    ResumeChoice, ShortcutRecovery, StartedLaunch, WindowObservation, find_shortcut, plan_project,
    prepare_launch, read_projects, read_shortcuts, start_launch_with_setup,
};
use windowdock_windows::WindowCandidate;
use windows_sys::Win32::Foundation::HWND;

use super::Desktop;
use crate::{
    agent_cli::{ProcessTree, ensure_hook_manifest},
    desktop::{session::observe_window, ui::popup},
};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum JobKey {
    Command { project: String, command: String },
    Shortcut(String),
}

enum Started {
    Command(Box<StartedLaunch>),
    Shortcut(Box<ShortcutRecovery>),
}

enum Job {
    Launching(mpsc::Receiver<io::Result<Started>>),
    Waiting { launch: Started, until: Instant },
}

#[derive(Default)]
pub(super) struct ProjectsUi {
    jobs: HashMap<JobKey, Job>,
    past: HashMap<JobKey, ProcessIdentity>,
    resumes: HashMap<String, (ResumeExpectation, Instant)>,
}

impl ProjectsUi {
    pub(super) fn launching(&self) -> bool {
        self.jobs
            .values()
            .any(|job| matches!(job, Job::Launching(_)))
    }

    fn queue(
        &mut self,
        key: JobKey,
        start: impl FnOnce() -> io::Result<Started> + Send + 'static,
    ) -> io::Result<()> {
        if self.jobs.contains_key(&key)
            || self
                .past
                .get(&key)
                .is_some_and(|process| process.still_running())
        {
            return Err(io::Error::other("This launcher is already running."));
        }
        let (send, receive) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("windowdock-project-launch".into())
            .spawn(move || {
                let _ = send.send(start());
            })?;
        self.jobs.insert(key, Job::Launching(receive));
        Ok(())
    }

    fn starting(&self, project: &str) -> HashSet<String> {
        self.jobs
            .keys()
            .filter_map(|key| match key {
                JobKey::Command {
                    project: current,
                    command,
                } if current == project => Some(command.clone()),
                _ => None,
            })
            .collect()
    }

    fn poll_start(&mut self) -> Vec<String> {
        let mut errors = Vec::new();
        let mut failed = Vec::new();
        for (key, job) in &mut self.jobs {
            let Job::Launching(receiver) = job else {
                continue;
            };
            match receiver.try_recv() {
                Ok(Ok(launch)) => {
                    if let Some(process) = match &launch {
                        Started::Command(command) => command.process,
                        Started::Shortcut(shortcut) => shortcut.process,
                    } {
                        self.past.insert(key.clone(), process);
                    }
                    let until = match &launch {
                        Started::Command(command) => command.deadline,
                        Started::Shortcut(_) => Instant::now() + Duration::from_secs(20),
                    };
                    *job = Job::Waiting { launch, until };
                }
                Ok(Err(error)) => {
                    errors.push(error.to_string());
                    failed.push(key.clone());
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    errors.push("The launcher stopped without reporting a result.".into());
                    failed.push(key.clone());
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        for key in failed {
            self.jobs.remove(&key);
        }
        errors
    }
}

impl Desktop {
    pub(super) fn project_menu(&mut self, anchor: HWND) -> io::Result<bool> {
        let projects = read_projects(&self.session.profile).map_err(io::Error::other)?;
        let Some(index) = popup(
            self.window,
            anchor,
            projects.iter().map(|project| (project.name.clone(), true)),
        ) else {
            if projects.is_empty() {
                self.set_status("No saved projects are available.".into());
            }
            return Ok(false);
        };
        let project = &projects[index];
        let candidates = self.session.catalog()?;
        let plan = self.plan_project(project, &candidates);
        let choices = plan.iter().map(|role| {
            let name = project
                .commands
                .iter()
                .find(|command| command.id == role.command_id)
                .map_or("", |command| command.name.as_str());
            let action = match role.state {
                ProjectState::Open => "Open window",
                ProjectState::Connect => "Connect window",
                ProjectState::Missing => "Launch",
                ProjectState::Starting => "Starting",
                ProjectState::Ambiguous => "Choose a unique window first",
            };
            (
                format!("{name} · {action}"),
                !matches!(role.state, ProjectState::Starting | ProjectState::Ambiguous),
            )
        });
        let Some(index) = popup(self.window, anchor, choices) else {
            return Ok(false);
        };
        self.execute_project_role(project, &plan[index], &candidates, true)
    }

    fn plan_project(
        &self,
        project: &ProjectProfile,
        candidates: &[WindowCandidate],
    ) -> Vec<windowdock_projects::ProjectRole> {
        let live = self.session.live.keys().cloned().collect();
        let windows = candidates.iter().map(observe_window).collect::<Vec<_>>();
        plan_project(
            project,
            &self.session.profile.groups.panels,
            &live,
            &windows,
            &self.projects.starting(&project.id),
        )
    }

    fn execute_project_role(
        &mut self,
        project: &ProjectProfile,
        role: &windowdock_projects::ProjectRole,
        candidates: &[WindowCandidate],
        user_action: bool,
    ) -> io::Result<bool> {
        match role.state {
            ProjectState::Open => {
                if user_action
                    && let Some(panel) = self.session.profile.groups.panels.iter().find(|panel| {
                        Some(panel.handle) == role.handle
                            && self.session.live.contains_key(&panel.id)
                    })
                {
                    let id = panel.id.clone();
                    self.focus_agent_panel(&id, "panel:project", None);
                }
                Ok(false)
            }
            ProjectState::Connect => {
                let candidate = candidates
                    .iter()
                    .find(|candidate| Some(candidate.handle.0 as i64) == role.handle)
                    .ok_or_else(|| io::Error::other("The project window is unavailable."))?;
                let workspace = self.project_workspace(project);
                let id = if let Some(saved) = &role.saved_role_id {
                    self.session.attach_saved(saved, candidate)?;
                    saved.clone()
                } else {
                    self.session.attach_into(candidate, &workspace)?
                };
                if let Some(panel) = self
                    .session
                    .profile
                    .groups
                    .panels
                    .iter_mut()
                    .find(|panel| panel.id == id)
                {
                    panel.project_id = Some(project.id.clone());
                    panel.command_id = Some(role.command_id.clone());
                    self.session.changed();
                }
                if user_action {
                    self.session.select(&workspace);
                }
                Ok(true)
            }
            ProjectState::Missing => {
                let command = project
                    .commands
                    .iter()
                    .find(|command| command.id == role.command_id)
                    .ok_or_else(|| io::Error::other("The project command was removed."))?;
                let mut context =
                    LaunchContext::new(std::env::current_exe()?, self.session.path())?;
                context.workspace_id = Some(self.project_workspace(project));
                context.previous_windows = candidates
                    .iter()
                    .map(|candidate| candidate.handle.0 as i64)
                    .collect();
                let saved = role.saved_role_id.as_ref().and_then(|saved| {
                    self.session
                        .profile
                        .groups
                        .panels
                        .iter()
                        .find(|panel| &panel.id == saved)
                });
                let choice =
                    if saved.is_some() && self.session.profile.settings.remember_agent_sessions {
                        ResumeChoice::Configured
                    } else {
                        ResumeChoice::Normal
                    };
                let launch = prepare_launch(project, command, &context, saved, choice)?;
                let key = JobKey::Command {
                    project: project.id.clone(),
                    command: command.id.clone(),
                };
                self.queue_command(key, launch)?;
                self.set_status(format!("{} · Starting", command.name));
                Ok(false)
            }
            ProjectState::Starting | ProjectState::Ambiguous => Ok(false),
        }
    }

    fn queue_command(&mut self, key: JobKey, launch: PreparedLaunch) -> io::Result<()> {
        let exe = std::env::current_exe()?;
        let profile = self.session.path().to_path_buf();
        self.projects.queue(key, move || {
            let started = start_launch_with_setup(launch, |provider, directory| {
                ensure_hook_manifest()?;
                let setup = windowdock_hook_setup::HookSetup::new(directory, &exe, &profile)
                    .map_err(io::Error::other)?;
                setup
                    .apply(&[provider], windowdock_hook_setup::HookAction::Install)
                    .map(drop)
                    .map_err(io::Error::other)
            })?;
            Ok(Started::Command(Box::new(started)))
        })
    }

    fn project_workspace(&self, project: &ProjectProfile) -> String {
        if self
            .session
            .profile
            .settings
            .workspace(&project.workspace_id)
            .is_some()
        {
            project.workspace_id.clone()
        } else {
            self.session.profile.settings.selected_workspace.clone()
        }
    }

    pub(super) fn pending_menu(&mut self, anchor: HWND) -> io::Result<bool> {
        let roles: Vec<_> = self
            .session
            .profile
            .restorable_panels(windowdock_profile::now_utc_ticks())
            .filter(|role| !self.session.live.contains_key(&role.id) && !role.linked)
            .cloned()
            .collect();
        let Some(index) = popup(
            self.window,
            anchor,
            roles.iter().map(|role| {
                let name = if role.alias.is_empty() {
                    &role.title
                } else {
                    &role.alias
                };
                (
                    name.clone(),
                    !self
                        .projects
                        .jobs
                        .contains_key(&JobKey::Shortcut(role.id.clone())),
                )
            }),
        ) else {
            return Ok(false);
        };
        let role = &roles[index];
        let shortcuts = read_shortcuts(&self.session.profile).map_err(io::Error::other)?;
        let shortcut = find_shortcut(role, &shortcuts);
        let candidates = self.session.catalog()?;
        let choices = [
            (
                self.locale.get("AgentInbox.RestoreWindow").to_owned(),
                shortcut.is_some(),
            ),
            (
                self.locale.get("AgentInbox.Rebind").to_owned(),
                !candidates.is_empty(),
            ),
        ];
        match popup(self.window, anchor, choices) {
            Some(0) if let Some(shortcut) = shortcut => {
                self.queue_shortcut(&role.id, shortcut.clone(), &candidates, false)?;
                self.set_status(format!("{} · Starting", role.title));
                Ok(false)
            }
            Some(1) => {
                if let Some(index) = popup(
                    self.window,
                    anchor,
                    candidates
                        .iter()
                        .map(|candidate| (candidate.title.clone(), true)),
                ) {
                    self.session.attach_saved(&role.id, &candidates[index])?;
                    self.session.select(&role.workspace_id);
                    return Ok(true);
                }
                Ok(false)
            }
            _ => Ok(false),
        }
    }

    fn queue_shortcut(
        &mut self,
        role: &str,
        shortcut: windowdock_projects::RecoveryShortcut,
        windows: &[WindowCandidate],
        startup: bool,
    ) -> io::Result<()> {
        let key = JobKey::Shortcut(role.to_owned());
        let previous = self.projects.past.get(&key).copied();
        let windows: Vec<_> = windows.iter().map(observe_window).collect();
        let role = role.to_owned();
        self.projects.queue(key, move || {
            ShortcutRecovery::start(role, &shortcut, &windows, startup, previous)
                .map(Box::new)
                .map(Started::Shortcut)
        })
    }

    pub(in crate::desktop) fn reopen_projects_at_startup(&mut self) {
        if let Err(error) = self.startup_projects() {
            self.set_status(error.to_string());
        }
    }

    fn startup_projects(&mut self) -> io::Result<()> {
        let projects = read_projects(&self.session.profile).map_err(io::Error::other)?;
        let shortcuts = read_shortcuts(&self.session.profile).map_err(io::Error::other)?;
        let use_shortcuts = self.session.profile.settings.restore_groups
            && shortcuts.iter().any(|shortcut| shortcut.reopen_on_startup);
        if !use_shortcuts && !projects.iter().any(|project| project.restore_on_startup) {
            return Ok(());
        }
        let candidates = self.session.catalog()?;
        let mut changed = false;
        for project in projects.iter().filter(|project| project.restore_on_startup) {
            for role in self.plan_project(project, &candidates) {
                match self.execute_project_role(project, &role, &candidates, false) {
                    Ok(attached) => changed |= attached,
                    Err(error) => self.set_status(error.to_string()),
                }
            }
        }
        if use_shortcuts {
            let roles = self
                .session
                .profile
                .restorable_panels(windowdock_profile::now_utc_ticks())
                .filter(|role| !self.session.live.contains_key(&role.id) && !role.linked)
                .filter(|role| {
                    !role
                        .project_id
                        .as_ref()
                        .zip(role.command_id.as_ref())
                        .is_some_and(|(project, command)| {
                            self.projects.jobs.contains_key(&JobKey::Command {
                                project: project.clone(),
                                command: command.clone(),
                            })
                        })
                })
                .filter_map(|role| {
                    find_shortcut(role, &shortcuts)
                        .filter(|shortcut| shortcut.reopen_on_startup)
                        .map(|shortcut| (role.id.clone(), shortcut.clone()))
                })
                .collect::<Vec<_>>();
            for (id, shortcut) in roles {
                if let Err(error) = self.queue_shortcut(&id, shortcut, &candidates, true) {
                    self.set_status(error.to_string());
                }
            }
        }
        if changed {
            self.update_controls();
        }
        Ok(())
    }

    pub(super) fn poll_projects(&mut self) {
        for failure in self.projects.poll_start() {
            self.set_status(failure);
        }
        if self
            .projects
            .jobs
            .values()
            .any(|job| matches!(job, Job::Waiting { .. }))
        {
            match self.match_launched_windows() {
                Ok(true) => self.update_controls(),
                Ok(false) => {}
                Err(error) => self.set_status(error.to_string()),
            }
        }
        self.verify_resumes();
    }

    fn match_launched_windows(&mut self) -> io::Result<bool> {
        let candidates = self.session.catalog()?;
        let parents = ProcessTree::snapshot();
        let observed: Vec<_> = candidates
            .iter()
            .map(|candidate| observation(candidate, &parents))
            .collect();
        let commands = self
            .projects
            .jobs
            .values()
            .filter_map(|job| match job {
                Job::Waiting {
                    launch: Started::Command(command),
                    ..
                } => Some(command.as_ref().clone()),
                _ => None,
            })
            .collect::<Vec<_>>();
        let now = Instant::now();
        let mut matches = Vec::new();
        let mut expired = Vec::new();
        let mut counts = HashMap::new();
        for (key, job) in &self.projects.jobs {
            let Job::Waiting { launch, until } = job else {
                continue;
            };
            let outcome = match launch {
                Started::Command(command) => command.observe(&observed, &commands, now),
                Started::Shortcut(shortcut) => shortcut.observe(&observed, now),
            };
            match outcome {
                LaunchMatch::Matched(window) => {
                    *counts.entry(window).or_insert(0) += 1;
                    matches.push((key.clone(), window));
                }
                LaunchMatch::TimedOut => {
                    expired.push((key.clone(), "No window matched the launcher."))
                }
                LaunchMatch::Ambiguous(_) if now >= *until => {
                    expired.push((key.clone(), "Several windows matched the launcher."))
                }
                _ => {}
            }
        }
        for (key, message) in expired {
            self.projects.jobs.remove(&key);
            self.set_status(message.into());
        }
        let mut attached = false;
        for (key, window) in matches {
            let unique = counts.get(&window) == Some(&1);
            if !unique {
                if matches!(self.projects.jobs.get(&key), Some(Job::Waiting { until, .. }) if now >= *until)
                {
                    self.projects.jobs.remove(&key);
                    self.set_status("Several launchers matched the same window.".into());
                }
                continue;
            }
            let Some(candidate) = candidates
                .iter()
                .find(|candidate| candidate.handle.0 as i64 == window)
            else {
                continue;
            };
            let Some(Job::Waiting { launch, .. }) = self.projects.jobs.remove(&key) else {
                continue;
            };
            match self.attach_launched(candidate, launch) {
                Ok(()) => attached = true,
                Err(error) => self.set_status(error.to_string()),
            }
        }
        Ok(attached)
    }

    fn attach_launched(&mut self, candidate: &WindowCandidate, launch: Started) -> io::Result<()> {
        match launch {
            Started::Shortcut(shortcut) => {
                self.session.attach_saved(&shortcut.role_id, candidate)?;
                self.set_status(format!("{} · Restored", candidate.title));
            }
            Started::Command(command) => {
                let id = if let Some(role) = &command.saved_role {
                    self.session.attach_saved(role, candidate)?;
                    role.clone()
                } else {
                    self.session.attach_into(candidate, &command.workspace_id)?
                };
                if let Some(panel) = self
                    .session
                    .profile
                    .groups
                    .panels
                    .iter_mut()
                    .find(|panel| panel.id == id)
                {
                    panel.alias.clone_from(&command.alias);
                    panel.agent_id = Some(command.token.clone());
                    panel.project_id = Some(command.project_id);
                    panel.command_id = Some(command.command_id);
                    panel.project_directory =
                        Some(command.directory.to_string_lossy().into_owned());
                    self.session.changed();
                }
                if let Some(expectation) = command.resume {
                    self.projects
                        .resumes
                        .insert(id, (expectation, Instant::now() + Duration::from_secs(30)));
                    self.set_status(self.locale.get("RecoveryReport.ResumeWaiting").to_owned());
                } else {
                    self.set_status(format!("{} · Connected", command.alias));
                }
            }
        }
        Ok(())
    }

    fn verify_resumes(&mut self) {
        let now = Instant::now();
        let results: Vec<_> = self
            .projects
            .resumes
            .iter()
            .filter_map(|(id, (expectation, until))| {
                let panel = self
                    .session
                    .profile
                    .groups
                    .panels
                    .iter()
                    .find(|panel| &panel.id == id)?;
                let handle = self.session.live.get(id)?;
                if !self.session.native_alive(*handle) {
                    return Some((id.clone(), "RecoveryReport.ResumeUnconfirmed"));
                }
                let process = i32::try_from(panel.process_id).ok().map(|pid| HookProcess {
                    id: pid,
                    start_ticks: panel.process_start_ticks,
                });
                let window = WindowIdentity {
                    handle: panel.handle,
                    process,
                };
                let verdict = self.agents.as_ref().and_then(|agents| {
                    agents
                        .activity
                        .signals()
                        .filter_map(|signal| {
                            expectation
                                .check(signal, window, false)
                                .map(|result| (signal.event_utc_ticks, result))
                        })
                        .max_by_key(|(ticks, _)| *ticks)
                        .map(|(_, verdict)| verdict)
                });
                let key = match verdict {
                    Some(ResumeVerdict::Confirmed) => "RecoveryReport.ResumeConfirmed",
                    Some(ResumeVerdict::Mismatch) => "RecoveryReport.ResumeMismatch",
                    None if now >= *until => "RecoveryReport.ResumeUnconfirmed",
                    None => return None,
                };
                Some((id.clone(), key))
            })
            .collect();
        for (id, message) in results {
            self.projects.resumes.remove(&id);
            self.set_status(self.locale.get(message).to_owned());
        }
    }
}

fn observation(candidate: &WindowCandidate, parents: &ProcessTree) -> WindowObservation {
    let mut observation = observe_window(candidate);
    observation.ancestors = parents
        .parents_of(candidate.process_id)
        .into_iter()
        .filter_map(|process| {
            u32::try_from(process.id).ok().map(|pid| ProcessIdentity {
                pid,
                start_ticks: process.start_ticks,
            })
        })
        .collect();
    observation
}
