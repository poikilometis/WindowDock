//! Saved launchers, shortcut recovery, and Git worktrees.

mod git;
mod launch;
mod models;
mod recovery;
#[cfg(windows)]
mod win32;

pub use git::{
    DiffPreview, GitCheckout, GitRepository, GitWorktree, TaskCheckout, WorktreeChange, find_git,
    propose_task_branch, worktree_baseline, worktree_changes, worktree_diff,
};
pub use launch::{
    LaunchContext, PreparedLaunch, ResumeChoice, StartedLaunch, expand_environment, prepare_launch,
    start_launch, start_launch_with_setup,
};
pub use models::{
    EnvironmentEntry, ProjectCommand, ProjectProfile, RecoveryShortcut, read_projects,
    read_shortcuts, write_projects, write_shortcuts,
};
pub use recovery::{
    LaunchMatch, ProcessIdentity, ProjectRole, ProjectState, RunningRoleMatch, ShortcutRecovery,
    ShortcutState, WindowObservation, find_shortcut, match_running_roles,
    match_running_roles_where, plan_project, shortcut_plan,
};
#[cfg(windows)]
pub use win32::project_shortcut_copy;
