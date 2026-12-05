use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use windowdock_profile::SavedPanel;

use crate::launch::{StartedLaunch, same_directory};
use crate::models::validate_shortcut;
use crate::{ProjectProfile, RecoveryShortcut};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ProcessIdentity {
    pub pid: u32,
    pub start_ticks: i64,
}

impl ProcessIdentity {
    pub fn verified(self) -> bool {
        self.pid != 0 && self.start_ticks > 0
    }

    pub fn still_running(self) -> bool {
        #[cfg(windows)]
        return self.verified() && crate::win32::query_process(self.pid) == Some(self);
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        return self.verified()
            && windowdock_agent::process_identity(self.pid)
                .is_some_and(|process| process.start_ticks == self.start_ticks);
        #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
        false
    }
}

#[derive(Clone, Debug, Default)]
pub struct WindowObservation {
    pub handle: i64,
    pub process: ProcessIdentity,
    pub ancestors: Vec<ProcessIdentity>,
    pub process_name: String,
    pub class_name: String,
    pub title: String,
    pub executable: Option<PathBuf>,
    pub directory: Option<PathBuf>,
    pub terminal: bool,
}

impl WindowObservation {
    fn descends_from(&self, process: ProcessIdentity) -> bool {
        process.verified() && (self.process == process || self.ancestors.contains(&process))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaunchMatch {
    Waiting,
    Matched(i64),
    Ambiguous(usize),
    TimedOut,
}

impl StartedLaunch {
    pub fn observe(
        &self,
        windows: &[WindowObservation],
        unfinished: &[StartedLaunch],
        now: Instant,
    ) -> LaunchMatch {
        if now >= self.deadline {
            return LaunchMatch::TimedOut;
        }
        let matches = unique_candidates(windows.iter().filter(|window| {
            let same_process = self
                .process
                .is_some_and(|process| process.verified() && process == window.process);
            if self.previous_windows.contains(&window.handle) && !same_process {
                return false;
            }
            if !pattern_matches(&self.title_pattern, &window.title) {
                return false;
            }
            let token_in_title =
                !self.token.is_empty() && contains_ordinal(&window.title, &self.token);
            let child = self
                .process
                .is_some_and(|process| window.descends_from(process));
            token_in_title
                || child
                || (self.launched_from_shortcut && self.shortcut_output(window, unfinished))
        }));
        describe_matches(&matches, false)
    }

    fn shortcut_output(&self, window: &WindowObservation, unfinished: &[StartedLaunch]) -> bool {
        if let Some(directory) = &window.directory {
            return same_directory(directory, &self.directory)
                && !unfinished.iter().any(|other| {
                    other.token != self.token && same_directory(&other.directory, &self.directory)
                });
        }
        !self.title_pattern.is_empty()
            && window.title.eq_ignore_ascii_case(&self.title_pattern)
            && !unfinished.iter().any(|other| {
                other.token != self.token
                    && other
                        .title_pattern
                        .eq_ignore_ascii_case(&self.title_pattern)
            })
    }

    pub fn can_retry(&self) -> bool {
        !self.process.is_some_and(ProcessIdentity::still_running)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunningRoleMatch<'a> {
    pub role_id: &'a str,
    pub handle: Option<i64>,
    pub candidate_count: usize,
}

/// Require a unique best score on both sides before restoring an existing window.
pub fn match_running_roles<'a>(
    roles: &'a [SavedPanel],
    windows: &[WindowObservation],
) -> Vec<RunningRoleMatch<'a>> {
    match_running_roles_where(roles, windows, |_, _| true)
}

pub fn match_running_roles_where<'a>(
    roles: &'a [SavedPanel],
    windows: &[WindowObservation],
    eligible: impl Fn(&SavedPanel, &WindowObservation) -> bool,
) -> Vec<RunningRoleMatch<'a>> {
    match_running_roles_scored(roles, windows, |_, role, window| {
        if eligible(role, window) {
            window_score(role, window)
        } else {
            0
        }
    })
}

pub fn match_running_roles_with_shortcuts<'a>(
    roles: &'a [SavedPanel],
    windows: &[WindowObservation],
    shortcuts: &[RecoveryShortcut],
) -> Vec<RunningRoleMatch<'a>> {
    let launchers = roles
        .iter()
        .map(|role| find_shortcut(role, shortcuts))
        .collect::<Vec<_>>();
    match_running_roles_scored(roles, windows, |index, role, window| {
        saved_window_score(role, window, launchers[index])
    })
}

fn match_running_roles_scored<'a>(
    roles: &'a [SavedPanel],
    windows: &[WindowObservation],
    score: impl Fn(usize, &SavedPanel, &WindowObservation) -> i32,
) -> Vec<RunningRoleMatch<'a>> {
    let mut by_role = vec![(0, 0, 0); roles.len()];
    let mut by_window = HashMap::new();
    let windows = unique_candidates(windows.iter());
    for (index, role) in roles.iter().enumerate() {
        for window in &windows {
            let score = score(index, role, window);
            if score == 0 {
                continue;
            }
            let current = &mut by_role[index];
            if score > current.1 {
                *current = (window.handle, score, 1);
            } else if score == current.1 {
                current.2 += 1;
            }
            let best = by_window.entry(window.handle).or_insert((index, 0, false));
            if score > best.1 {
                *best = (index, score, false);
            } else if score == best.1 {
                best.2 = true;
            }
        }
    }
    roles
        .iter()
        .enumerate()
        .map(|(index, role)| {
            let (handle, _, count) = by_role[index];
            let unique = count == 1
                && by_window
                    .get(&handle)
                    .is_some_and(|(owner, _, tied)| *owner == index && !tied);
            RunningRoleMatch {
                role_id: &role.id,
                handle: unique.then_some(handle),
                candidate_count: count,
            }
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShortcutState {
    Ready,
    Manual,
    Unavailable,
    Busy,
    Ambiguous(usize),
}

pub fn find_shortcut<'a>(
    role: &SavedPanel,
    shortcuts: &'a [RecoveryShortcut],
) -> Option<&'a RecoveryShortcut> {
    let mut valid = shortcuts.iter().filter(|shortcut| shortcut.valid());
    if let Some(id) = role.explicit_shortcut_id() {
        return valid.find(|shortcut| shortcut.id == id);
    }
    let mut matching = valid.filter(|shortcut| {
        matches_app(
            shortcut,
            &role.process_name,
            &role.class_name,
            role.executable_path.as_deref().map(Path::new),
        )
    });
    matching.next().filter(|_| matching.next().is_none())
}

/// A shortcut can share its executable and title with a regular terminal.
/// Only an original window or an explicitly configured output title can be reused.
pub fn shortcut_allows_reattach(
    role: &SavedPanel,
    shortcut: &RecoveryShortcut,
    window: &WindowObservation,
) -> bool {
    original_window(role, window) || configured_output(shortcut, window)
}

/// A lost explicit shortcut still reserves the role for its original window.
fn saved_window_allows_reattach(
    role: &SavedPanel,
    shortcut: Option<&RecoveryShortcut>,
    window: &WindowObservation,
) -> bool {
    match shortcut {
        Some(shortcut) => shortcut_allows_reattach(role, shortcut, window),
        None => role.explicit_shortcut_id().is_none() || original_window(role, window),
    }
}

fn saved_window_score(
    role: &SavedPanel,
    window: &WindowObservation,
    shortcut: Option<&RecoveryShortcut>,
) -> i32 {
    if !saved_window_allows_reattach(role, shortcut, window) {
        return 0;
    }
    let score = window_score(role, window);
    if shortcut.is_some_and(|shortcut| configured_output(shortcut, window)) {
        // An explicitly configured launcher title can identify a different
        // terminal host after reboot. Rank it below the original window identity.
        score.max(950)
    } else {
        score
    }
}

fn configured_output(shortcut: &RecoveryShortcut, window: &WindowObservation) -> bool {
    shortcut
        .launch_title
        .as_ref()
        .is_some_and(|title| !title.trim().is_empty())
        && matches_output(shortcut, window)
}

fn original_window(role: &SavedPanel, window: &WindowObservation) -> bool {
    role.handle == window.handle
        && role.process_id == window.process.pid
        && role.process_start_ticks > 0
        && role.process_start_ticks == window.process.start_ticks
}

/// Review an already-authorized shortcut before asking the shell to start it.
pub fn shortcut_plan(
    shortcut: &RecoveryShortcut,
    windows: &[WindowObservation],
    startup: bool,
    last_launch: Option<ProcessIdentity>,
) -> ShortcutState {
    if startup && !shortcut.reopen_on_startup {
        return ShortcutState::Manual;
    }
    if !shortcut.valid() || validate_shortcut(Path::new(&shortcut.path)).is_err() {
        return ShortcutState::Unavailable;
    }
    if last_launch.is_some_and(ProcessIdentity::still_running) {
        return ShortcutState::Busy;
    }
    let existing = unique_candidates(
        windows
            .iter()
            .filter(|window| matches_output(shortcut, window)),
    )
    .len();
    if existing > 0 {
        ShortcutState::Ambiguous(existing)
    } else {
        ShortcutState::Ready
    }
}

#[derive(Clone, Debug)]
pub struct ShortcutRecovery {
    pub role_id: String,
    pub shortcut: RecoveryShortcut,
    pub process: Option<ProcessIdentity>,
    previous: HashSet<(i64, ProcessIdentity)>,
    deadline: Instant,
}

impl ShortcutRecovery {
    pub fn start(
        role_id: impl Into<String>,
        shortcut: &RecoveryShortcut,
        windows: &[WindowObservation],
        startup: bool,
        last_launch: Option<ProcessIdentity>,
    ) -> io::Result<Self> {
        let state = shortcut_plan(shortcut, windows, startup, last_launch);
        if state != ShortcutState::Ready {
            return Err(io::Error::other(format!(
                "The saved shortcut is not ready to launch ({state:?})."
            )));
        }
        let process = open_recovery_process(Path::new(&shortcut.path))?;
        Ok(Self {
            role_id: role_id.into(),
            shortcut: shortcut.clone(),
            process,
            previous: windows
                .iter()
                .map(|window| (window.handle, window.process))
                .collect(),
            deadline: Instant::now() + Duration::from_secs(20),
        })
    }

    pub fn observe(&self, windows: &[WindowObservation], now: Instant) -> LaunchMatch {
        let mut candidates = unique_candidates(windows.iter().filter(|window| {
            matches_output(&self.shortcut, window)
                && !self.previous.contains(&(window.handle, window.process))
        }));
        if candidates.len() > 1
            && let Some(process) = self.process
        {
            let descendants = candidates
                .iter()
                .copied()
                .filter(|window| window.descends_from(process))
                .collect::<Vec<_>>();
            if !descendants.is_empty() {
                candidates = descendants;
            }
        }
        describe_matches(&candidates, now >= self.deadline)
    }
}

#[cfg(windows)]
fn open_recovery_process(path: &Path) -> io::Result<Option<ProcessIdentity>> {
    crate::win32::open_shortcut(path)
}

#[cfg(not(windows))]
fn open_recovery_process(_: &Path) -> io::Result<Option<ProcessIdentity>> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Windows shortcuts require Windows.",
    ))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectState {
    Open,
    Connect,
    Starting,
    Missing,
    Ambiguous,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectRole {
    pub command_id: String,
    pub saved_role_id: Option<String>,
    pub state: ProjectState,
    pub handle: Option<i64>,
    pub candidate_count: usize,
}

/// Determine what can be reused before launching anything. Supply eligible desktop windows
/// and the IDs of attached roles. An HWND cannot be claimed by two commands.
pub fn plan_project(
    project: &ProjectProfile,
    roles: &[SavedPanel],
    live: &HashSet<String>,
    windows: &[WindowObservation],
    starting: &HashSet<String>,
) -> Vec<ProjectRole> {
    plan_project_with_shortcuts(project, roles, live, windows, starting, &[])
}

pub fn plan_project_with_shortcuts(
    project: &ProjectProfile,
    roles: &[SavedPanel],
    live: &HashSet<String>,
    windows: &[WindowObservation],
    starting: &HashSet<String>,
    shortcuts: &[RecoveryShortcut],
) -> Vec<ProjectRole> {
    let claimed = roles
        .iter()
        .filter(|role| {
            live.contains(&role.id) && role.project_id.as_deref().is_some_and(|id| !id.is_empty())
        })
        .map(|role| role.handle)
        .collect::<HashSet<_>>();
    let windows = unique_candidates(
        windows
            .iter()
            .filter(|window| !claimed.contains(&window.handle)),
    );
    let mut plan = Vec::new();
    for command in &project.commands {
        if command.executable.trim().is_empty() {
            continue;
        }
        let belongs = |role: &&SavedPanel| {
            role.project_id.as_deref() == Some(&project.id)
                && role.command_id.as_deref() == Some(&command.id)
        };
        let open = roles
            .iter()
            .filter(belongs)
            .filter(|role| live.contains(&role.id))
            .collect::<Vec<_>>();
        let pending = roles
            .iter()
            .filter(belongs)
            .filter(|role| !live.contains(&role.id))
            .collect::<Vec<_>>();
        let saved = match pending.as_slice() {
            [saved] => Some(*saved),
            _ => None,
        };
        let saved_role_id = saved.map(|role| role.id.clone());
        let (state, handle, count) = match open.as_slice() {
            [role] => (ProjectState::Open, Some(role.handle), 1),
            [] if starting.contains(&command.id) => (ProjectState::Starting, None, 0),
            [] if pending.len() > 1 => (ProjectState::Ambiguous, None, pending.len()),
            [] => {
                let shortcut = saved.and_then(|role| find_shortcut(role, shortcuts));
                let allowed = |window: &&WindowObservation| {
                    saved.is_none_or(|role| saved_window_allows_reattach(role, shortcut, window))
                };
                let mut matches = best_for(saved, windows.iter().copied(), shortcut);
                if matches.is_empty()
                    && !command.reuse_process.is_empty()
                    && !command.reuse_title.is_empty()
                {
                    let process_pattern = command.reuse_process.as_str();
                    let suffix = process_pattern.get(process_pattern.len().saturating_sub(4)..);
                    let process_pattern =
                        if suffix.is_some_and(|suffix| suffix.eq_ignore_ascii_case(".exe")) {
                            process_pattern
                                .get(..process_pattern.len() - 4)
                                .unwrap_or(process_pattern)
                        } else {
                            process_pattern
                        };
                    matches = windows
                        .iter()
                        .copied()
                        .filter(allowed)
                        .filter(|window| {
                            pattern_matches(process_pattern, &window.process_name)
                                && pattern_matches(&command.reuse_title, &window.title)
                        })
                        .collect();
                    let directory_matches = matches
                        .iter()
                        .copied()
                        .filter(|window| {
                            window.directory.as_ref().is_some_and(|folder| {
                                same_directory(folder, Path::new(&command.directory))
                            })
                        })
                        .collect::<Vec<_>>();
                    if directory_matches.is_empty() {
                        matches.retain(|window| {
                            window.directory.is_none() || command.directory.is_empty()
                        });
                    } else {
                        matches = directory_matches;
                    }
                }
                let legacy = matches.is_empty()
                    && roles.iter().any(|role| {
                        role.project_id.as_deref().is_none_or(str::is_empty)
                            && role
                                .agent_id
                                .as_deref()
                                .is_some_and(|value| !value.is_empty())
                            && role.workspace_id == project.workspace_id
                            && role.alias == command.name
                    });
                match matches.as_slice() {
                    [window] => (ProjectState::Connect, Some(window.handle), 1),
                    [] if legacy => (ProjectState::Ambiguous, None, 1),
                    [] => (ProjectState::Missing, None, 0),
                    _ => (ProjectState::Ambiguous, None, matches.len()),
                }
            }
            _ => (ProjectState::Ambiguous, None, open.len()),
        };
        plan.push(ProjectRole {
            command_id: command.id.clone(),
            saved_role_id,
            state,
            handle,
            candidate_count: count,
        });
    }
    let mut owners = HashMap::new();
    for role in &plan {
        if let Some(handle) = role.handle {
            *owners.entry(handle).or_insert(0) += 1;
        }
    }
    for role in &mut plan {
        if role.state == ProjectState::Connect
            && role.handle.is_some_and(|handle| owners[&handle] > 1)
        {
            role.state = ProjectState::Ambiguous;
            role.handle = None;
        }
    }
    plan
}

fn best_for<'a>(
    saved: Option<&SavedPanel>,
    windows: impl Iterator<Item = &'a WindowObservation>,
    shortcut: Option<&RecoveryShortcut>,
) -> Vec<&'a WindowObservation> {
    let Some(saved) = saved else {
        return Vec::new();
    };
    let mut highest = 0;
    let mut matches = Vec::new();
    for window in windows {
        let score = saved_window_score(saved, window, shortcut);
        if score > highest {
            highest = score;
            matches.clear();
        }
        if score != 0 && score == highest {
            matches.push(window);
        }
    }
    matches
}

fn unique_candidates<'a>(
    windows: impl Iterator<Item = &'a WindowObservation>,
) -> Vec<&'a WindowObservation> {
    let mut seen = HashSet::new();
    windows
        .filter(|window| window.handle != 0 && seen.insert(window.handle))
        .collect()
}

fn describe_matches(windows: &[&WindowObservation], expired: bool) -> LaunchMatch {
    match windows {
        [window] => LaunchMatch::Matched(window.handle),
        [] if expired => LaunchMatch::TimedOut,
        [] => LaunchMatch::Waiting,
        _ => LaunchMatch::Ambiguous(windows.len()),
    }
}

fn matches_app(
    shortcut: &RecoveryShortcut,
    process: &str,
    window_class: &str,
    executable: Option<&Path>,
) -> bool {
    ordinal_eq(&shortcut.process_name, process)
        && same_class(&shortcut.class_name, window_class)
        && shortcut.executable_path.as_deref().is_none_or(|path| {
            path.trim().is_empty()
                || executable.is_some_and(|image| ordinal_eq(path, &image.to_string_lossy()))
        })
}

fn matches_output(shortcut: &RecoveryShortcut, window: &WindowObservation) -> bool {
    let app = matches_app(
        shortcut,
        &window.process_name,
        &window.class_name,
        window.executable.as_deref(),
    );
    match shortcut
        .launch_title
        .as_deref()
        .filter(|title| !title.trim().is_empty())
    {
        Some(title) => (app || window.terminal) && title == window.title,
        None => app,
    }
}

fn window_score(saved: &SavedPanel, window: &WindowObservation) -> i32 {
    if !ordinal_eq(&saved.process_name, &window.process_name)
        || !same_class(&saved.class_name, &window.class_name)
    {
        return 0;
    }
    let known_process = saved.process_id == window.process.pid
        && saved.process_start_ticks > 0
        && saved.process_start_ticks == window.process.start_ticks;
    if known_process && window.handle == saved.handle {
        return 1000;
    }
    if let Some(path) = saved
        .executable_path
        .as_deref()
        .filter(|path| !path.trim().is_empty())
        && let Some(observed) = &window.executable
        && !ordinal_eq(path, &observed.to_string_lossy())
    {
        return 0;
    }
    let title = saved.title == window.title;
    if known_process && title {
        return 900;
    }
    if let Some(directory) = saved
        .project_directory
        .as_deref()
        .filter(|path| !path.trim().is_empty())
        && let Some(observed) = &window.directory
    {
        return if same_directory(Path::new(directory), observed) {
            if title { 800 } else { 700 }
        } else {
            0
        };
    }
    if title && !saved.title.trim().is_empty() {
        500
    } else {
        0
    }
}

fn same_class(left: &str, right: &str) -> bool {
    fn avalonia(name: &str) -> bool {
        name.strip_prefix("Avalonia-").is_some_and(|id| {
            id.len() == 36
                && id.bytes().enumerate().all(|(index, byte)| {
                    if [8, 13, 18, 23].contains(&index) {
                        byte == b'-'
                    } else {
                        byte.is_ascii_hexdigit()
                    }
                })
        })
    }
    left == right || avalonia(left) && avalonia(right)
}

fn ordinal_eq(left: &str, right: &str) -> bool {
    if left.is_ascii() && right.is_ascii() {
        left.eq_ignore_ascii_case(right)
    } else {
        left.to_uppercase() == right.to_uppercase()
    }
}

fn contains_ordinal(value: &str, pattern: &str) -> bool {
    value.to_uppercase().contains(&pattern.to_uppercase())
}

fn pattern_matches(pattern: &str, title: &str) -> bool {
    let pattern = pattern.trim();
    if pattern.is_empty() {
        return true;
    }
    if !pattern.contains(['*', '?']) {
        return contains_ordinal(title, pattern);
    }
    let pattern = pattern.to_uppercase().encode_utf16().collect::<Vec<_>>();
    let title = title.to_uppercase().encode_utf16().collect::<Vec<_>>();
    let (mut position, mut index, mut last_star) = (0, 0, None);
    while index < title.len() {
        if pattern
            .get(position)
            .is_some_and(|&item| item == u16::from(b'?') || item == title[index])
        {
            position += 1;
            index += 1;
        } else if pattern.get(position) == Some(&u16::from(b'*')) {
            last_star = Some((position, index));
            position += 1;
        } else if let Some((star, tried)) = last_star {
            position = star + 1;
            index = tried + 1;
            last_star = Some((star, index));
        } else {
            return false;
        }
    }
    pattern[position..]
        .iter()
        .all(|&item| item == u16::from(b'*'))
}
