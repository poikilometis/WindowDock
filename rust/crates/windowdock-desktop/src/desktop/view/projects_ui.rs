use std::{
    collections::{HashMap, HashSet, VecDeque},
    io,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use windowdock_agent::{ResumeExpectation, ResumeVerdict};
use windowdock_profile::SavedPanel;
use windowdock_projects::{
    LaunchContext, LaunchMatch, PreparedLaunch, ProcessIdentity, ProjectProfile, ProjectRole,
    ProjectState, ResumeChoice, ShortcutRecovery, StartedLaunch, WindowObservation,
    plan_project_with_shortcuts, prepare_launch, read_projects, read_shortcuts,
    start_launch_with_setup, write_projects,
};
use windowdock_windows::WindowCandidate;
use windows_sys::Win32::Foundation::HWND;

use super::Desktop;
use crate::{
    agent_cli::{ProcessTree, ensure_hook_manifest},
    desktop::{
        agents::{identities, store_binding, unique_process_window},
        session::observe_window,
        ui::popup,
    },
};

mod editor;
mod recovery;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum JobKey {
    Command { project: String, command: String },
    Shortcut(String),
}

enum Started {
    Command(Box<StartedLaunch>, Option<i64>),
    Shortcut(Box<ShortcutRecovery>),
}

enum Job {
    Launching(mpsc::Receiver<io::Result<Started>>),
    Waiting { launch: Started, until: Instant },
}

#[derive(Clone, Debug)]
enum Attempt {
    Failed(String),
    TimedOut,
    Ambiguous(usize),
}

struct ConversationCheck {
    expectation: ResumeExpectation,
    until: Instant,
    activity_version: Option<u64>,
}

impl ConversationCheck {
    fn new(expectation: ResumeExpectation) -> Self {
        Self {
            expectation,
            until: Instant::now() + Duration::from_secs(45),
            activity_version: None,
        }
    }
}

#[derive(Default)]
pub(super) struct ProjectsUi {
    jobs: HashMap<JobKey, Job>,
    past: HashMap<JobKey, ProcessIdentity>,
    attempts: HashMap<JobKey, Attempt>,
    resumes: HashMap<String, ConversationCheck>,
    reports: HashMap<String, recovery::Report>,
    queued_shortcuts: VecDeque<recovery::QueuedShortcut>,
    active_shortcut: Option<recovery::QueuedShortcut>,
}

impl ProjectsUi {
    pub(super) fn checking_conversation(&self, id: &str) -> bool {
        self.resumes.contains_key(id)
    }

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
        self.attempts.remove(&key);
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
                        Started::Command(command, _) => command.process,
                        Started::Shortcut(shortcut) => shortcut.process,
                    } {
                        self.past.insert(key.clone(), process);
                    }
                    let until = match &launch {
                        Started::Command(command, _) => command.deadline,
                        Started::Shortcut(_) => Instant::now() + Duration::from_secs(20),
                    };
                    *job = Job::Waiting { launch, until };
                }
                Ok(Err(error)) => {
                    failed.push((key.clone(), error.to_string()));
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    failed.push((
                        key.clone(),
                        "The launcher stopped without reporting a result.".into(),
                    ));
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        for (key, error) in failed {
            self.jobs.remove(&key);
            self.attempts.insert(key, Attempt::Failed(error.clone()));
            errors.push(error);
        }
        errors
    }
}

impl Desktop {
    pub(super) fn project_menu(&mut self, anchor: HWND) -> io::Result<bool> {
        let projects = read_projects(&self.session.profile).map_err(io::Error::other)?;
        let entries = [
            (
                self.locale.get("MainWindowCommands.ManageProjects").into(),
                true,
            ),
            (self.locale.get("TaskFlow.NewAgent").into(), true),
        ];
        let Some(index) = popup(
            self.window,
            anchor,
            entries
                .into_iter()
                .chain(projects.iter().map(|project| (project.name.clone(), true))),
        ) else {
            return Ok(false);
        };
        match index {
            0 => {
                if let Some(updated) = editor::manage_projects(
                    self.window,
                    self.locale,
                    projects,
                    &self.session.profile.settings.workspaces,
                    &self.session.profile.settings.selected_workspace,
                    &self.session.profile.groups.panels,
                )? {
                    if updated != read_projects(&self.session.profile).map_err(io::Error::other)? {
                        write_projects(&mut self.session.profile, &updated)
                            .map_err(io::Error::other)?;
                        self.session.changed();
                        self.session.save()?;
                    }
                    return Ok(true);
                }
                Ok(false)
            }
            1 => self.new_task(),
            _ => {
                let project = &projects[index - 2];
                let windows = self.session.catalog_including_minimized(true)?;
                let rows = self.plan_rows(project, &windows)?;
                let ambiguous = rows
                    .iter()
                    .any(|(role, _)| role.state == ProjectState::Ambiguous);
                let can_retry = rows.iter().any(|(role, _)| self.retryable(project, role));
                let Some(options) = editor::preview_project(
                    self.window,
                    self.locale,
                    project,
                    rows.into_iter().map(|(_, row)| row),
                    ambiguous,
                    can_retry,
                )?
                else {
                    return Ok(false);
                };
                self.open_project(project, options, true)
            }
        }
    }

    pub(super) fn open_saved_project(
        &mut self,
        project: &ProjectProfile,
        start_missing: bool,
        resume: bool,
    ) -> io::Result<bool> {
        self.open_project(
            project,
            editor::OpenOptions {
                start_missing,
                resume,
                retry: false,
            },
            true,
        )
    }

    fn open_project(
        &mut self,
        project: &ProjectProfile,
        options: editor::OpenOptions,
        select: bool,
    ) -> io::Result<bool> {
        let candidates = self.session.catalog_including_minimized(true)?;
        let plan = self.plan_project(project, &candidates)?;
        let (mut changed, mut attached, mut starting, mut unresolved) = (false, 0, 0, 0);
        let mut errors = Vec::new();
        let resume = if options.resume {
            ResumeChoice::Configured
        } else {
            ResumeChoice::Normal
        };
        let workspace = self.project_workspace(project);
        let checkpoint = select.then(|| {
            self.session.checkpoint(
                &self
                    .locale
                    .get("Workflow.OpenProject")
                    .replace("{0}", &project.name),
            )
        });
        for role in &plan {
            let key = command_key(project, &role.command_id);
            if role.state == ProjectState::Missing
                && (!options.start_missing
                    || self.projects.attempts.contains_key(&key)
                        && (!options.retry || !self.retryable(project, role)))
            {
                unresolved += 1;
                continue;
            }
            match self.execute_project_role(project, role, &candidates, resume.clone()) {
                Ok(true) => {
                    changed = true;
                    attached += 1;
                }
                Ok(false) => match role.state {
                    ProjectState::Open => attached += 1,
                    ProjectState::Starting | ProjectState::Missing => starting += 1,
                    _ => unresolved += 1,
                },
                Err(error) => {
                    self.projects
                        .attempts
                        .insert(key, Attempt::Failed(error.to_string()));
                    let name = project
                        .commands
                        .iter()
                        .find(|command| command.id == role.command_id)
                        .map_or("", |command| command.name.as_str());
                    errors.push(format!("{name} · {error}"));
                    unresolved += 1;
                }
            }
        }
        let summary = self
            .locale
            .get("Workflow.ProjectSummary")
            .replace("{0}", &attached.to_string())
            .replace("{1}", &starting.to_string())
            .replace("{2}", &unresolved.to_string());
        self.set_status(match errors.first() {
            Some(error) => format!("{summary} {error}"),
            None => summary,
        });
        if select && !plan.is_empty() {
            self.session.select(&workspace);
        }
        if let Some(checkpoint) = checkpoint
            && changed
        {
            self.session.record(checkpoint);
        }
        if select && !errors.is_empty() {
            let rows = self.plan_rows(project, &self.session.catalog_including_minimized(true)?)?;
            editor::project_report(
                self.window,
                self.locale,
                rows.into_iter().map(|(_, row)| row),
            )?;
        }
        let last = select
            .then(|| {
                self.session
                    .live_panels()
                    .filter(|panel| panel.project_id.as_ref() == Some(&project.id))
                    .max_by_key(|panel| panel.activated_utc)
                    .map(|panel| panel.id.clone())
            })
            .flatten();
        if let Some(panel) = last {
            return self.activate_window(&panel);
        }
        Ok(select || changed)
    }

    fn retryable(&self, project: &ProjectProfile, role: &ProjectRole) -> bool {
        let key = command_key(project, &role.command_id);
        role.state == ProjectState::Missing
            && self.projects.attempts.contains_key(&key)
            && self
                .projects
                .past
                .get(&key)
                .is_none_or(|process| !process.still_running())
    }

    fn plan_rows(
        &self,
        project: &ProjectProfile,
        candidates: &[WindowCandidate],
    ) -> io::Result<Vec<(ProjectRole, String)>> {
        Ok(self
            .plan_project(project, candidates)?
            .into_iter()
            .map(|role| {
                let key = command_key(project, &role.command_id);
                let name = project
                    .commands
                    .iter()
                    .find(|command| command.id == role.command_id)
                    .map_or("", |command| command.name.as_str());
                let caption = role.handle.and_then(|handle| {
                    candidates
                        .iter()
                        .find(|candidate| candidate.handle.0 as i64 == handle)
                        .map(|candidate| candidate.title.as_str())
                        .or_else(|| {
                            self.session
                                .profile
                                .groups
                                .panels
                                .iter()
                                .find(|panel| panel.handle == handle)
                                .map(panel_name)
                        })
                });
                let state = match role.state {
                    ProjectState::Open => "Workflow.Project.Open",
                    ProjectState::Connect => "Workflow.Project.Connect",
                    ProjectState::Missing => "Workflow.Project.Missing",
                    ProjectState::Starting => "Workflow.Project.Starting",
                    ProjectState::Ambiguous => "Workflow.Project.Ambiguous",
                };
                let status = if matches!(role.state, ProjectState::Missing | ProjectState::Connect)
                {
                    self.projects
                        .attempts
                        .get(&key)
                        .map(|attempt| attempt.describe(self.locale, false))
                } else {
                    None
                }
                .unwrap_or_else(|| self.locale.get(state).into());
                let row = match caption {
                    Some(caption) => format!("{name} · {status} · {caption}"),
                    None => format!("{name} · {status}"),
                };
                (role, row)
            })
            .collect())
    }

    fn plan_project(
        &self,
        project: &ProjectProfile,
        candidates: &[WindowCandidate],
    ) -> io::Result<Vec<ProjectRole>> {
        let mut live = HashSet::new();
        let suppressed = self
            .session
            .profile
            .groups
            .suppressed
            .iter()
            .collect::<HashSet<_>>();
        let signals = self.capture_signals();
        let mut windows = candidates
            .iter()
            .filter(|candidate| {
                !suppressed.contains(&format!(
                    "{}:{}:{}",
                    candidate.process_id, candidate.process_start_ticks, candidate.handle.0
                ))
            })
            .map(|candidate| {
                let mut observed = observe_window(candidate);
                observed.directory = self
                    .session
                    .directory_for(candidate, candidates, &signals)
                    .map(Into::into);
                observed
            })
            .collect::<Vec<_>>();
        for panel in self.session.live_panels() {
            let Some(&handle) = self
                .session
                .live
                .get(&panel.id)
                .filter(|handle| self.session.native_alive(**handle))
            else {
                continue;
            };
            live.insert(panel.id.clone());
            let linked = self.session.linked.get(&handle);
            let observation = observe_panel(
                panel,
                linked
                    .map(|window| window.title.clone())
                    .or_else(|| self.session.host.title(handle)),
            );
            windows.push(observation);
        }
        let shortcuts = read_shortcuts(&self.session.profile).map_err(io::Error::other)?;
        Ok(plan_project_with_shortcuts(
            project,
            &self.session.profile.groups.panels,
            &live,
            &windows,
            &self.projects.starting(&project.id),
            &shortcuts,
        ))
    }

    fn execute_project_role(
        &mut self,
        project: &ProjectProfile,
        role: &windowdock_projects::ProjectRole,
        candidates: &[WindowCandidate],
        choice: ResumeChoice,
    ) -> io::Result<bool> {
        let command = project
            .commands
            .iter()
            .find(|command| command.id == role.command_id)
            .ok_or_else(|| io::Error::other("The project command was removed."))?;
        match role.state {
            ProjectState::Open => Ok(false),
            ProjectState::Connect => {
                let saved = role
                    .saved_role_id
                    .as_deref()
                    .map(|id| self.saved_role(id))
                    .transpose()?;
                let docked = self
                    .session
                    .live
                    .iter()
                    .find(|(_, handle)| {
                        Some(handle.0 as i64) == role.handle && self.session.native_alive(**handle)
                    })
                    .map(|(id, _)| id.clone());
                let id = if let Some(docked) = docked {
                    if let Some(saved) = &saved {
                        self.bind_docked_role(saved, &docked, "RecoveryReport.LiveAttached")?;
                        saved.id.clone()
                    } else {
                        docked
                    }
                } else {
                    let candidate = candidates
                        .iter()
                        .find(|candidate| Some(candidate.handle.0 as i64) == role.handle)
                        .ok_or_else(|| io::Error::other("The project window is unavailable."))?;
                    if let Some(saved) = &saved {
                        self.session.attach_saved(&saved.id, candidate)?;
                        self.observe_reattached(
                            saved,
                            Some(command),
                            "RecoveryReport.LiveAttached",
                        );
                        saved.id.clone()
                    } else {
                        self.session
                            .attach_into(candidate, &self.project_workspace(project))?
                    }
                };
                self.associate_project_role(&id, project, command);
                self.projects
                    .attempts
                    .remove(&command_key(project, &command.id));
                Ok(true)
            }
            ProjectState::Missing => {
                let saved = role.saved_role_id.as_ref().and_then(|saved| {
                    self.session
                        .profile
                        .groups
                        .panels
                        .iter()
                        .find(|panel| &panel.id == saved)
                });
                let mut context =
                    LaunchContext::new(std::env::current_exe()?, self.session.path())?;
                context.workspace_id = Some(saved.map_or_else(
                    || self.project_workspace(project),
                    |saved| saved.workspace_id.clone(),
                ));
                if saved.is_some_and(|saved| {
                    self.session
                        .available_slot(&saved.workspace_id, Some(saved.order))
                        .is_none()
                }) {
                    return Err(io::Error::other(
                        self.locale.get("RecoveryReport.TabFull").to_owned(),
                    ));
                }
                context.previous_windows = candidates
                    .iter()
                    .map(|candidate| candidate.handle.0 as i64)
                    .chain(self.session.live.values().map(|handle| handle.0 as i64))
                    .collect();
                let choice = if self.session.profile.settings.remember_agent_sessions {
                    choice
                } else {
                    ResumeChoice::Normal
                };
                let launch = prepare_launch(project, command, &context, saved, choice)?;
                let key = command_key(project, &command.id);
                self.queue_command(key, launch, None)?;
                Ok(false)
            }
            ProjectState::Starting | ProjectState::Ambiguous => Ok(false),
        }
    }

    fn queue_command(
        &mut self,
        key: JobKey,
        launch: PreparedLaunch,
        replace_from: Option<i64>,
    ) -> io::Result<()> {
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
            Ok(Started::Command(Box::new(started), replace_from))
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
        let mut changed = false;
        for project in projects.iter().filter(|project| project.restore_on_startup) {
            changed |= self.open_project(
                project,
                editor::OpenOptions {
                    start_missing: true,
                    resume: true,
                    retry: false,
                },
                false,
            )?;
        }
        if self.session.profile.settings.restore_groups {
            self.schedule_startup_shortcuts(&projects)?;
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
        self.advance_shortcut_queue();
    }

    fn match_launched_windows(&mut self) -> io::Result<bool> {
        let candidates = self.session.catalog_including_minimized(true)?;
        let parents = ProcessTree::snapshot();
        let signals = self.capture_signals();
        let observed: Vec<_> = candidates
            .iter()
            .map(|candidate| {
                let mut observed = observation(candidate, &parents);
                observed.directory = self
                    .session
                    .directory_for(candidate, &candidates, &signals)
                    .map(Into::into);
                observed
            })
            .collect();
        let commands = self
            .projects
            .jobs
            .values()
            .filter_map(|job| match job {
                Job::Waiting {
                    launch: Started::Command(command, _),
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
                Started::Command(command, _) => command.observe(&observed, &commands, now),
                Started::Shortcut(shortcut) => shortcut.observe(&observed, now),
            };
            match outcome {
                LaunchMatch::Matched(window) => {
                    *counts.entry(window).or_insert(0) += 1;
                    matches.push((key.clone(), window));
                }
                LaunchMatch::TimedOut => expired.push((key.clone(), Attempt::TimedOut)),
                LaunchMatch::Ambiguous(count) if now >= *until => {
                    expired.push((key.clone(), Attempt::Ambiguous(count)))
                }
                _ => {}
            }
        }
        for (key, attempt) in expired {
            self.projects.jobs.remove(&key);
            self.set_status(attempt.describe(self.locale, matches!(key, JobKey::Shortcut(_))));
            self.projects.attempts.insert(key, attempt);
        }
        let mut attached = false;
        for (key, window) in matches {
            let unique = counts.get(&window) == Some(&1);
            if !unique {
                if matches!(self.projects.jobs.get(&key), Some(Job::Waiting { until, .. }) if now >= *until)
                {
                    self.projects.jobs.remove(&key);
                    let attempt = Attempt::Ambiguous(counts[&window]);
                    self.set_status(
                        attempt.describe(self.locale, matches!(key, JobKey::Shortcut(_))),
                    );
                    self.projects.attempts.insert(key, attempt);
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
                Err(error) => {
                    self.set_status(error.to_string());
                    self.projects
                        .attempts
                        .insert(key, Attempt::Failed(error.to_string()));
                }
            }
        }
        Ok(attached)
    }

    fn attach_launched(&mut self, candidate: &WindowCandidate, launch: Started) -> io::Result<()> {
        match launch {
            Started::Shortcut(shortcut) => {
                let saved = self.saved_role(&shortcut.role_id)?;
                self.session.attach_saved(&shortcut.role_id, candidate)?;
                if let Some(panel) = self
                    .session
                    .profile
                    .groups
                    .panels
                    .iter_mut()
                    .find(|panel| panel.id == shortcut.role_id)
                {
                    panel.recovery_shortcut_id = Some(shortcut.shortcut.id.clone());
                }
                self.observe_reattached(&saved, None, "RecoveryReport.ShortcutAttached");
            }
            Started::Command(command, replace_from) => {
                let id = if let Some(role) = &command.saved_role {
                    if let Some(previous) = replace_from
                        && self
                            .session
                            .live
                            .get(role)
                            .is_some_and(|handle| handle.0 as i64 == previous)
                    {
                        self.session.replace_saved(role, candidate)?;
                        if let Some(agents) = &mut self.agents {
                            agents.activity.detach_panel(role);
                        }
                    } else {
                        self.session.attach_saved(role, candidate)?;
                    }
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
                    if panel.alias.trim().is_empty() {
                        panel.alias.clone_from(&command.alias);
                    }
                    panel.agent_id = Some(command.token.clone());
                    panel.project_id = Some(command.project_id);
                    panel.command_id = Some(command.command_id);
                    panel.project_directory =
                        Some(command.directory.to_string_lossy().into_owned());
                    if command.fresh_conversation {
                        panel.hook_sessions.clear();
                        panel.terminal_targets.clear();
                        panel.agent_sessions.clear();
                    } else if let Some(resume) = &command.resume {
                        panel
                            .hook_sessions
                            .retain(|key| *key == resume.expected.key);
                        panel
                            .terminal_targets
                            .retain(|target| target["Key"].as_str() == Some(&resume.expected.key));
                    }
                    self.session.changed();
                }
                self.note_recovered(&id, "RecoveryReport.ProjectAttached", command.resume);
            }
        }
        Ok(())
    }

    fn verify_resumes(&mut self) {
        if self.projects.resumes.is_empty() {
            return;
        }
        let now = Instant::now();
        let identities = self
            .agents
            .as_ref()
            .filter(|agents| {
                self.projects
                    .resumes
                    .values()
                    .any(|check| check.activity_version != Some(agents.activity_version))
            })
            .map_or_else(Vec::new, |_| identities(&self.session));
        let results: Vec<_> = self
            .projects
            .resumes
            .iter_mut()
            .filter_map(|(id, check)| {
                if !self.session.live.contains_key(id) {
                    return Some((id.clone(), "RecoveryReport.ResumeUnconfirmed", true, None));
                }
                let verdict = self
                    .agents
                    .as_ref()
                    .filter(|agents| check.activity_version != Some(agents.activity_version))
                    .and_then(|agents| {
                        check.activity_version = Some(agents.activity_version);
                        let identity = identities
                            .iter()
                            .find(|identity| identity.id == id && identity.live)?;
                        let window = identity.window;
                        let expectation = &check.expectation;
                        let unique = std::cell::OnceCell::new();
                        agents
                            .activity
                            .signals()
                            .filter_map(|signal| {
                                let process_owned = expectation.launch_token.is_none()
                                    && signal.console_handle != window.handle
                                    && signal.provider == Some(expectation.expected.provider)
                                    && signal.event_utc_ticks >= expectation.started_utc
                                    && window.process.is_some_and(|process| {
                                        signal
                                            .process_chain
                                            .as_ref()
                                            .is_some_and(|chain| chain.contains(&process))
                                    })
                                    && *unique.get_or_init(|| {
                                        unique_process_window(&self.session, &identities, identity)
                                    });
                                expectation
                                    .check(signal, window, process_owned)
                                    .map(|result| (result, signal))
                            })
                            .max_by_key(|(result, signal)| {
                                (*result == ResumeVerdict::Confirmed, signal.event_utc_ticks)
                            })
                    });
                let (key, finished, confirmed) =
                    match verdict {
                        Some((ResumeVerdict::Confirmed, signal)) => {
                            ("RecoveryReport.ResumeConfirmed", true, Some(signal.clone()))
                        }
                        Some((ResumeVerdict::Mismatch, _)) => {
                            ("RecoveryReport.ResumeMismatch", false, None)
                        }
                        None if now >= check.until
                            && self.projects.reports.get(id).is_some_and(|report| {
                                report.key == "RecoveryReport.ResumeWaiting"
                            }) =>
                        {
                            ("RecoveryReport.ResumeUnconfirmed", false, None)
                        }
                        None => return None,
                    };
                Some((id.clone(), key, finished, confirmed))
            })
            .collect();
        for (id, message, finished, confirmed) in results {
            if finished {
                self.projects.resumes.remove(&id);
            }
            if self
                .projects
                .reports
                .get(&id)
                .is_none_or(|report| report.key != message)
            {
                self.projects
                    .reports
                    .insert(id.clone(), recovery::Report::new(message));
                self.set_status(self.locale.get(message).to_owned());
            }
            if let Some(signal) = confirmed {
                store_binding(&mut self.session, &id, &signal, true);
                if let Some(agents) = &mut self.agents
                    && let Some(key) = &signal.session_key
                {
                    agents.activity.bind(key, &id);
                }
            }
        }
    }
}

fn command_key(project: &ProjectProfile, command: &str) -> JobKey {
    JobKey::Command {
        project: project.id.clone(),
        command: command.to_owned(),
    }
}

fn panel_name(panel: &SavedPanel) -> &str {
    if panel.alias.trim().is_empty() {
        &panel.title
    } else {
        &panel.alias
    }
}

fn observe_panel(panel: &SavedPanel, title: Option<String>) -> WindowObservation {
    WindowObservation {
        handle: panel.handle,
        process: ProcessIdentity {
            pid: panel.process_id,
            start_ticks: panel.process_start_ticks,
        },
        process_name: panel.process_name.clone(),
        class_name: panel.class_name.clone(),
        title: title.unwrap_or_else(|| panel.title.clone()),
        executable: panel.executable_path.as_deref().map(Into::into),
        directory: panel.project_directory.as_deref().map(Into::into),
        terminal: matches!(
            panel.class_name.as_str(),
            "CASCADIA_HOSTING_WINDOW_CLASS" | "ConsoleWindowClass"
        ),
        ..WindowObservation::default()
    }
}

impl Attempt {
    fn describe(&self, locale: windowdock_l10n::Locale, shortcut: bool) -> String {
        match self {
            Self::Failed(error) => format!(
                "{} · {error}",
                locale.get(if shortcut {
                    "RecoveryReport.ShortcutFailed"
                } else {
                    "RecoveryReport.ProjectFailed"
                })
            ),
            Self::TimedOut => locale
                .get(if shortcut {
                    "RecoveryReport.ShortcutTimedOut"
                } else {
                    "RecoveryReport.ProjectTimedOut"
                })
                .into(),
            Self::Ambiguous(count) => locale
                .get("RecoveryReport.SeveralMatches")
                .replace("{0}", &count.to_string()),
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
