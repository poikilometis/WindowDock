//! Saved launchers, shortcut recovery, and Git worktrees.

#[cfg(windows)]
mod diff_editor;

mod git;
mod issue;
mod launch;
mod models;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod posix;
mod recovery;
mod task_services;
#[cfg(windows)]
mod win32;

#[cfg(windows)]
pub use diff_editor::open_diff_in_editor;
pub use git::{
    DiffPreview, GitCheckout, GitRepository, GitWorktree, TaskCheckout, WorktreeChange, find_git,
    propose_task_branch, worktree_baseline, worktree_changes, worktree_diff,
};
pub use issue::{IssueLink, IssueProvider, parse_issue_link};
pub use launch::{
    LaunchContext, PreparedLaunch, ResumeChoice, StartedLaunch, expand_environment, prepare_launch,
    saved_conversations, start_launch, start_launch_with_setup,
};
pub use models::{
    EnvironmentEntry, ProjectCommand, ProjectProfile, RecoveryShortcut, read_projects,
    read_shortcuts, write_projects, write_shortcuts,
};
pub use recovery::{
    LaunchMatch, ProcessIdentity, ProjectRole, ProjectState, RunningRoleMatch, ShortcutRecovery,
    ShortcutState, WindowObservation, find_shortcut, match_running_roles,
    match_running_roles_where, match_running_roles_with_shortcuts, plan_project,
    plan_project_with_shortcuts, shortcut_allows_reattach, shortcut_plan,
};
pub use task_services::{
    IssueInfo, PullRequest, TaskCheck, TaskServiceError, lookup_issue, pull_request,
};
#[cfg(windows)]
pub use win32::project_shortcut_copy;
