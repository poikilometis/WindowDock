use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use windowdock_profile::new_id;
use windowdock_projects::{
    GitRepository, ProjectCommand, WorktreeChange, find_git, propose_task_branch, worktree_baseline,
};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let directory = std::env::temp_dir().join(format!("windowdock-git-{}", new_id()));
        std::fs::create_dir(&directory).unwrap();
        Self(directory)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let root = std::env::temp_dir().canonicalize().ok();
        if let Ok(path) = self.0.canonicalize()
            && path.parent() == root.as_deref()
            && path
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("windowdock-git-"))
        {
            let _ = std::fs::remove_dir_all(path);
        }
    }
}

fn git(path: &Path, args: &[&str]) {
    let output = Command::new(find_git().unwrap())
        .current_dir(path)
        .args([
            "-c",
            "user.name=WindowDock Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.autocrlf=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "Fixture Git command failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn create_real_worktree_from_selected_base_and_review_all_changes() {
    let scratch = Scratch::new();
    let root = scratch.0.join("Repo with spaces");
    let task_directory = scratch.0.join("Task with spaces");
    std::fs::create_dir(&root).unwrap();
    git(&root, &["init", "-b", "main"]);
    git(&root, &["config", "core.autocrlf", "false"]);
    for (name, value) in [
        ("tracked.txt", "original\n"),
        ("rename source.txt", "unchanged\n"),
        ("deleted.txt", "remove\n"),
    ] {
        std::fs::write(root.join(name), value).unwrap();
    }
    git(&root, &["add", "--", "."]);
    git(&root, &["commit", "-m", "Base fixture"]);
    git(
        &root,
        &[
            "remote",
            "add",
            "origin",
            "git@github.com:example/windowdock-fixture.git",
        ],
    );
    let repo = GitRepository::inspect(&root).unwrap();
    assert_eq!(repo.branch, "main");
    assert_eq!(repo.bases, ["main"]);
    assert_eq!(
        repo.github_repository.as_deref(),
        Some("example/windowdock-fixture")
    );
    let branch = propose_task_branch("Review 42 / diff");
    assert_eq!(branch, "task/review-42-diff");
    assert_eq!(
        repo.default_directory(&branch).file_name().unwrap(),
        "task-review-42-diff"
    );
    assert_eq!(
        repo.create_worktree("main", &branch, &root.join(".git").join("fixture"))
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
    let checkout = repo
        .create_worktree("main", &branch, &task_directory)
        .unwrap();
    assert_eq!(checkout.base_commit, repo.head);
    assert_eq!(checkout.branch, branch);
    let worktrees = GitRepository::worktrees(&task_directory).unwrap().unwrap();
    assert_eq!(worktrees.current.branch, branch);
    assert_eq!(worktrees.worktrees.len(), 2);
    assert_eq!(worktrees.repository, "Repo with spaces");

    std::fs::write(task_directory.join("committed.txt"), "added\n").unwrap();
    git(&task_directory, &["add", "--", "committed.txt"]);
    git(&task_directory, &["commit", "-m", "Task committed change"]);
    std::fs::write(task_directory.join("tracked.txt"), "updated\n").unwrap();
    std::fs::remove_file(task_directory.join("deleted.txt")).unwrap();
    git(
        &task_directory,
        &["mv", "rename source.txt", "rename target.txt"],
    );
    std::fs::write(task_directory.join("新しい.txt"), "scratch\n").unwrap();
    let changes = checkout.changes().unwrap();
    assert_eq!(changes.len(), 5);
    let file = |name| changes.iter().find(|file| file.path == name).unwrap();
    assert!(file("committed.txt").is_new);
    assert!(file("deleted.txt").deleted);
    assert_eq!(
        file("rename target.txt").original_path.as_deref(),
        Some("rename source.txt")
    );
    let untracked = file("新しい.txt");
    assert!(untracked.is_new && untracked.untracked);
    assert!(
        checkout
            .diff(untracked, false)
            .unwrap()
            .text
            .contains("+scratch")
    );
    assert!(
        checkout
            .diff(file("tracked.txt"), true)
            .unwrap()
            .text
            .contains("+updated")
    );
    assert_eq!(
        worktree_baseline(
            &task_directory,
            file("tracked.txt"),
            Some(&checkout.base_commit)
        )
        .unwrap()
        .unwrap(),
        b"original\n"
    );
    assert_eq!(
        std::fs::read(root.join("tracked.txt")).unwrap(),
        b"original\n"
    );
    assert!(root.join("deleted.txt").is_file());
    assert!(!root.join("committed.txt").exists());
    assert!(
        repo.create_worktree("main", &branch, &scratch.0.join("another"))
            .is_err()
    );
    let unsafe_path = WorktreeChange {
        path: "../outside.txt".into(),
        ..untracked.clone()
    };
    assert_eq!(
        checkout.diff(&unsafe_path, false).unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );

    let template = ProjectCommand {
        reuse_process: "terminal".into(),
        resume_arguments: "resume {sessionId}".into(),
        resume_session_key: Some("previous".into()),
        ..ProjectCommand::new()
    };
    let project = checkout.project(
        "tab",
        "Review task",
        &template,
        Some("https://github.com/example/windowdock-fixture/issues/41"),
    );
    let launcher = &project.commands[0];
    assert_ne!(launcher.id, template.id);
    assert_eq!(
        launcher.task_base_commit.as_deref(),
        Some(checkout.base_commit.as_str())
    );
    assert!(launcher.resume_session_key.is_none());
    assert!(launcher.reuse_process.is_empty() && launcher.resume_arguments.is_empty());
    assert_eq!(
        launcher.task_issue_url.as_deref(),
        Some("https://github.com/example/windowdock-fixture/issues/41")
    );
}
