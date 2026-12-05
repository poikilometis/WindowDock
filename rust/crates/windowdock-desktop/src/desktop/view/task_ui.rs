pub(super) mod git_index;
mod review;
mod wizard;

use std::{
    cell::RefCell,
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::{Duration, Instant},
};

use windowdock_agent::{InboxEntry, Status, current_ticks};
use windowdock_l10n::Locale;
use windowdock_profile::SavedPanel;
use windowdock_projects::{
    GitRepository, ProjectCommand, ProjectProfile, TaskServiceError, WorktreeChange,
    expand_environment, parse_issue_link, read_projects, worktree_changes, write_projects,
};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{PostMessageW, WM_APP, WM_CLOSE},
};

use super::Desktop;

pub(in crate::desktop) const TASK_EVENTS: u32 = WM_APP + 51;
const MAX_BACKGROUND_SUMMARIES: usize = 4;
const SUMMARY_CACHE_LIMIT: usize = 96;

#[derive(Clone)]
struct Launcher {
    label: String,
    workspace: String,
    command: ProjectCommand,
}

struct TaskRequest {
    repository: GitRepository,
    source: String,
    branch: String,
    destination: PathBuf,
    label: String,
    launcher: Launcher,
    issue: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
struct ReviewContext {
    directory: PathBuf,
    base: Option<String>,
    base_directory: Option<PathBuf>,
    issue: Option<String>,
}

struct Review {
    repository: GitRepository,
    base: String,
    issue: Option<String>,
    files: Vec<WorktreeChange>,
}

impl ReviewContext {
    fn new(directory: &str, command: Option<&ProjectCommand>) -> Option<Self> {
        let directory = PathBuf::from(expand_environment(directory.trim()));
        if !directory.is_absolute() {
            return None;
        }
        let base = command.and_then(|command| command.task_base_commit.clone());
        let issue = command
            .and_then(|command| command.task_issue_url.as_deref())
            .and_then(parse_issue_link)
            .map(|issue| issue.url.to_string());
        let base_directory = command
            .map(|command| PathBuf::from(expand_environment(command.directory.trim())))
            .filter(|path| path.is_absolute());
        Some(Self {
            directory,
            base,
            base_directory,
            issue,
        })
    }

    fn inspect(&self) -> io::Result<Review> {
        let repository = GitRepository::inspect(&self.directory)?;
        let same_checkout = self.base_directory.as_ref().is_none_or(|directory| {
            same_path(directory, &repository.root)
                || GitRepository::worktrees(directory)
                    .ok()
                    .flatten()
                    .is_some_and(|checkout| same_path(&checkout.current.path, &repository.root))
        });
        let configured_base = self
            .base
            .as_ref()
            .filter(|commit| same_checkout && repository.contains_commit(commit));
        let base = configured_base
            .cloned()
            .unwrap_or_else(|| repository.head.clone());
        let issue = self
            .issue
            .as_ref()
            .filter(|_| same_checkout && (self.base.is_none() || configured_base.is_some()))
            .cloned();
        let files = worktree_changes(&repository.root, Some(&base))?;
        Ok(Review {
            repository,
            base,
            issue,
            files,
        })
    }
}

fn same_path(left: &Path, right: &Path) -> bool {
    let left = left.canonicalize().unwrap_or_else(|_| left.to_owned());
    let right = right.canonicalize().unwrap_or_else(|_| right.to_owned());
    left.to_string_lossy().to_lowercase() == right.to_string_lossy().to_lowercase()
}

struct Job<T>(Receiver<T>);

impl<T: Send + 'static> Job<T> {
    fn start(host: Option<HWND>, task: impl FnOnce() -> T + Send + 'static) -> io::Result<Self> {
        let (send, receive) = mpsc::sync_channel(1);
        let host = host.map(|window| window as isize);
        thread::Builder::new()
            .name("windowdock-git-task".into())
            .spawn(move || {
                if send.send(task()).is_ok()
                    && let Some(host) = host
                {
                    // SAFETY: this is a scalar wake-up message without any borrowed data.
                    unsafe { PostMessageW(host as HWND, TASK_EVENTS, 0, 0) };
                }
            })?;
        Ok(Self(receive))
    }

    fn poll(&self) -> Result<Option<T>, io::Error> {
        match self.0.try_recv() {
            Ok(value) => Ok(Some(value)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => {
                Err(io::Error::other("The background Git task stopped."))
            }
        }
    }
}

fn take_event<T: Send + 'static>(job: &mut Option<Job<T>>) -> io::Result<Option<T>> {
    let Some(pending) = job else {
        return Ok(None);
    };
    let event = pending.poll();
    if !matches!(event, Ok(None)) {
        job.take();
    }
    event
}

type ChangeCounts = (usize, usize);

struct Summary {
    valid_until: Instant,
    counts: Option<ChangeCounts>,
}

#[derive(Default)]
struct Summaries {
    cache: HashMap<ReviewContext, Summary>,
    pending: Vec<(ReviewContext, Job<Option<ChangeCounts>>)>,
}

impl Summaries {
    fn counts(&mut self, host: HWND, context: ReviewContext) -> Option<ChangeCounts> {
        let old = self.cache.get(&context);
        let existing = old.and_then(|summary| summary.counts);
        if old.is_none_or(|summary| summary.valid_until <= Instant::now())
            && self.pending.len() < MAX_BACKGROUND_SUMMARIES
            && !self.pending.iter().any(|(query, _)| query == &context)
        {
            let query = context.clone();
            if let Ok(job) = Job::start(Some(host), move || {
                query
                    .inspect()
                    .ok()
                    .map(|review| change_counts(&review.files))
            }) {
                self.pending.push((context, job));
            }
        }
        existing
    }

    fn drain(&mut self) -> bool {
        let previous = self.pending.len();
        let now = Instant::now();
        self.pending.retain_mut(|(context, job)| {
            let counts = match job.poll() {
                Ok(None) => return true,
                result => result.ok().flatten().flatten(),
            };
            if self.cache.len() >= SUMMARY_CACHE_LIMIT
                && let Some(oldest) = self
                    .cache
                    .iter()
                    .min_by_key(|(_, summary)| summary.valid_until)
                    .map(|(oldest, _)| oldest.clone())
            {
                self.cache.remove(&oldest);
            }
            self.cache.insert(
                context.clone(),
                Summary {
                    valid_until: now + Duration::from_secs(if counts.is_some() { 15 } else { 60 }),
                    counts,
                },
            );
            false
        });
        self.pending.len() != previous
    }
}

fn change_counts(files: &[WorktreeChange]) -> ChangeCounts {
    let added = files.iter().filter(|file| file.is_new).count();
    (added, files.len().saturating_sub(added))
}

fn count_label(locale: Locale, (added, changed): ChangeCounts) -> String {
    locale
        .get("TaskFlow.Changes")
        .replace("{0}", &added.to_string())
        .replace("{1}", &changed.to_string())
}

fn service_error(locale: Locale, error: TaskServiceError) -> String {
    let (key, parameter) = error.locale_key();
    locale
        .get(key)
        .replace("{0}", parameter.as_deref().unwrap_or_default())
}

#[derive(Default)]
pub(super) struct TaskUi {
    creation: Option<Job<io::Result<ProjectProfile>>>,
    review: Option<Job<io::Result<Review>>>,
    summaries: RefCell<Summaries>,
    pub(super) git_index: RefCell<git_index::GitIndex>,
    close_after_creation: bool,
}

impl Desktop {
    pub(super) fn new_task(&mut self) -> io::Result<bool> {
        if self.tasks.creation.is_some() || self.update.busy() {
            return Ok(false);
        }
        let projects = read_projects(&self.session.profile).map_err(io::Error::other)?;
        let launchers: Vec<_> = projects
            .iter()
            .flat_map(|project| {
                project
                    .commands
                    .iter()
                    .filter(|command| !command.executable.trim().is_empty())
                    .map(|command| Launcher {
                        label: format!("{} · {}", project.name, command.name),
                        workspace: project.workspace_id.clone(),
                        command: command.clone(),
                    })
            })
            .collect();
        if launchers.is_empty() {
            self.set_status(self.locale.get("TaskFlow.NoLaunchers").to_owned());
            return Ok(false);
        }
        let current = &self.session.profile.settings.selected_workspace;
        let preferred = launchers
            .iter()
            .position(|launcher| launcher.workspace == *current)
            .unwrap_or_default();
        let Some(request) = wizard::show(self.window, self.locale, &launchers, preferred)? else {
            return Ok(false);
        };
        let workspace = self
            .session
            .profile
            .settings
            .workspace(&request.launcher.workspace)
            .map_or_else(|| current.clone(), |tab| tab.id.clone());
        self.tasks.creation = Some(Job::start(Some(self.window), move || {
            let checkout = request.repository.create_worktree(
                &request.source,
                &request.branch,
                &request.destination,
            )?;
            Ok(checkout.project(
                &workspace,
                &request.label,
                &request.launcher.command,
                request.issue.as_deref(),
            ))
        })?);
        self.set_status(self.locale.get("TaskFlow.Creating").to_owned());
        Ok(false)
    }

    pub(in crate::desktop) fn defer_close_for_task(&mut self) -> bool {
        if self.tasks.creation.is_some() {
            self.tasks.close_after_creation = true;
            true
        } else {
            false
        }
    }

    pub(in crate::desktop) fn poll_tasks(&mut self) {
        let creation = take_event(&mut self.tasks.creation);
        if !matches!(creation, Ok(None)) {
            let closing = std::mem::take(&mut self.tasks.close_after_creation);
            match creation.and_then(|value| value.transpose()) {
                Ok(Some(project)) => {
                    if let Err(error) = self.finish_created_task(&project, closing) {
                        let directory = project
                            .commands
                            .first()
                            .map_or("", |command| &command.directory);
                        self.set_status(
                            self.locale
                                .get("TaskFlow.LaunchFailed")
                                .replace("{0}", directory)
                                .replace("{1}", &error.to_string()),
                        );
                        return;
                    }
                }
                Err(error) => self.set_status(error.to_string()),
                Ok(None) => {}
            }
            if closing {
                // SAFETY: this is a scalar close request for the live host on its own UI thread.
                unsafe { PostMessageW(self.window, WM_CLOSE, 0, 0) };
                return;
            }
        }
        match take_event(&mut self.tasks.review).and_then(|value| value.transpose()) {
            Ok(Some(review)) => {
                let shared = self.worktree_is_shared(&review.repository.root);
                if let Err(error) = review::show(self.window, self.locale, review, shared) {
                    self.set_status(error.to_string());
                } else {
                    self.set_status(String::new());
                }
            }
            Err(error) => self.set_status(error.to_string()),
            Ok(None) => {}
        }
        let summaries = self.tasks.summaries.borrow_mut().drain();
        let metadata = self.poll_git_index();
        if summaries || metadata {
            self.refresh_agent_controls();
        }
    }

    fn finish_created_task(&mut self, project: &ProjectProfile, closing: bool) -> io::Result<()> {
        let mut projects = read_projects(&self.session.profile).map_err(io::Error::other)?;
        projects.push(project.clone());
        write_projects(&mut self.session.profile, &projects).map_err(io::Error::other)?;
        self.session.changed();
        self.session.save()?;
        if !closing {
            self.session.select(&project.workspace_id);
            self.open_saved_project(project, true, false)?;
            self.update_controls();
        }
        Ok(())
    }

    pub(super) fn task_review_entry(
        &self,
        entry: &InboxEntry,
        projects: &[ProjectProfile],
    ) -> (bool, Option<String>) {
        let context = (entry.status == Status::Done)
            .then(|| self.agent_task_context(entry, projects, false))
            .flatten();
        let Some(context) = context else {
            return (false, None);
        };
        let summary = self
            .tasks
            .summaries
            .borrow_mut()
            .counts(self.window, context)
            .map(|counts| count_label(self.locale, counts));
        (true, summary)
    }

    pub(super) fn review_task(&mut self, id: &str) {
        if self.tasks.review.is_some() {
            return;
        }
        let projects = read_projects(&self.session.profile).unwrap_or_default();
        let context = self
            .agents
            .as_ref()
            .and_then(|agents| {
                agents
                    .inbox
                    .recent(current_ticks())
                    .find(|entry| entry.id == id)
            })
            .filter(|entry| entry.status == Status::Done)
            .and_then(|entry| self.agent_task_context(entry, &projects, true));
        if let Some(context) = context {
            self.card.take();
            match Job::start(Some(self.window), move || context.inspect()) {
                Ok(job) => {
                    self.tasks.review = Some(job);
                    self.set_status(self.locale.get("TaskFlow.Loading").to_owned());
                }
                Err(error) => self.set_status(error.to_string()),
            }
        }
    }

    fn agent_task_context(
        &self,
        entry: &InboxEntry,
        projects: &[ProjectProfile],
        verify: bool,
    ) -> Option<ReviewContext> {
        let agents = self.agents.as_ref()?;
        let panel_id = if verify {
            agents.route(&self.session, entry)
        } else {
            agents
                .activity
                .activity(&entry.key)
                .and_then(|activity| activity.panel_id.as_ref())
                .or(entry.panel_id.as_ref())
                .cloned()
        };
        if let Some(id) = panel_id.filter(|id| self.session.live.contains_key(id))
            && let Some(panel) = self
                .session
                .profile
                .groups
                .panels
                .iter()
                .find(|panel| panel.id == id)
            && let Some((directory, command)) = self.project_folder(panel, projects)
        {
            return ReviewContext::new(directory, command);
        }
        let project = projects
            .iter()
            .find(|project| Some(project.id.as_str()) == entry.project_key.as_deref())?;
        match project.commands.as_slice() {
            [only] => ReviewContext::new(&only.directory, Some(only)),
            _ => None,
        }
    }

    pub(super) fn project_folder<'a>(
        &'a self,
        panel: &'a SavedPanel,
        projects: &'a [ProjectProfile],
    ) -> Option<(&'a str, Option<&'a ProjectCommand>)> {
        let command = panel
            .project_id
            .as_deref()
            .and_then(|id| projects.iter().find(|project| project.id == id))
            .and_then(|project| {
                project
                    .commands
                    .iter()
                    .find(|command| Some(command.id.as_str()) == panel.command_id.as_deref())
            });
        let directory = self
            .agents
            .as_ref()
            .and_then(|agents| agents.activity.panel(&panel.id))
            .and_then(|activity| activity.directory.as_deref())
            .or(panel.project_directory.as_deref())
            .or_else(|| command.map(|command| command.directory.as_str()))?;
        Some((directory, command))
    }

    fn worktree_is_shared(&self, root: &Path) -> bool {
        let projects = read_projects(&self.session.profile).unwrap_or_default();
        let root = root
            .to_string_lossy()
            .trim_end_matches(['\\', '/'])
            .to_lowercase();
        self.session
            .profile
            .groups
            .panels
            .iter()
            .filter(|panel| self.session.live.contains_key(&panel.id))
            .filter_map(|panel| self.project_folder(panel, &projects))
            .map(|(folder, _)| expand_environment(folder).to_lowercase())
            .filter(|folder| {
                folder == &root
                    || folder
                        .strip_prefix(&root)
                        .is_some_and(|tail| tail.starts_with(['\\', '/']))
            })
            .take(2)
            .count()
            > 1
    }
}
