use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use crate::issue::{parse_issue_link, valid_github_name};
use crate::launch::expand_environment;
use crate::models::is_commit_id;
use crate::{ProjectCommand, ProjectProfile};
use windowdock_profile::new_id;

const READ_TIMEOUT: Duration = Duration::from_secs(10);
const CHECKOUT_TIMEOUT: Duration = Duration::from_secs(180);
const PREVIEW_LIMIT: usize = 256 * 1024;
const OUTPUT_LIMIT: usize = 8 * 1024 * 1024;

const GIT_ENVIRONMENT: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_SHALLOW_FILE",
    "GIT_GRAFT_FILE",
    "GIT_QUARANTINE_PATH",
    "GIT_PREFIX",
    "GIT_INTERNAL_SUPER_PREFIX",
    "GIT_CONFIG",
    "GIT_CONFIG_COUNT",
    "GIT_CONFIG_PARAMETERS",
    "GIT_EXTERNAL_DIFF",
    "GIT_DIFF_OPTS",
    "GIT_PAGER",
    "ANTHROPIC_API_KEY",
    "WINDOWDOCK_GITHUB_AGENT_TOKEN",
    "WINDOWDOCK_LINEAR_API_KEY",
    "GH_TOKEN",
    "GITHUB_TOKEN",
];

#[derive(Clone, Debug)]
pub struct GitWorktree {
    pub path: PathBuf,
    pub branch: String,
    pub head: String,
    pub bare: bool,
    pub prunable: bool,
}

impl GitWorktree {
    pub fn label(&self) -> &str {
        if self.branch.is_empty() {
            self.head.get(..8).unwrap_or(&self.head)
        } else {
            &self.branch
        }
    }
}

#[derive(Clone, Debug)]
pub struct GitCheckout {
    pub repository: String,
    pub current: GitWorktree,
    pub worktrees: Vec<GitWorktree>,
}

#[derive(Clone, Debug)]
pub struct GitRepository {
    git: PathBuf,
    pub root: PathBuf,
    pub branch: String,
    pub head: String,
    pub bases: Vec<String>,
    pub github_repository: Option<String>,
}

#[derive(Clone, Debug)]
pub struct TaskCheckout {
    pub branch: String,
    pub directory: PathBuf,
    pub base_commit: String,
}

impl TaskCheckout {
    /// Create a saved launcher specific to the new checkout. The caller saves it
    /// before launching so the worktree remains accessible if the terminal fails.
    pub fn project(
        &self,
        workspace_id: &str,
        name: &str,
        launcher: &ProjectCommand,
        issue: Option<&str>,
    ) -> ProjectProfile {
        let mut project = ProjectProfile::new(workspace_id);
        project.name = name.trim().into();
        let mut command = launcher.clone();
        command.id = new_id();
        command.name.clone_from(&project.name);
        command.directory = self.directory.to_string_lossy().into();
        command.reuse_process.clear();
        command.reuse_title.clear();
        command.resume_arguments.clear();
        command.resume_session_key = None;
        command.task_issue_url = issue
            .and_then(parse_issue_link)
            .map(|issue| issue.url.to_string());
        command.task_base_commit = Some(self.base_commit.clone());
        project.commands.push(command);
        project
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeChange {
    pub path: String,
    pub is_new: bool,
    pub untracked: bool,
    pub original_path: Option<String>,
    pub deleted: bool,
}

#[derive(Clone, Debug)]
pub struct DiffPreview {
    pub text: String,
    pub truncated: bool,
}

pub fn find_git() -> Option<PathBuf> {
    find_program("git")
}

pub(crate) fn find_program(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let program = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    };
    std::env::split_paths(&path)
        .filter(|path| path.is_absolute())
        .map(|path| path.join(&program))
        .find(|path| path.is_file())
}

pub fn propose_task_branch(name: &str) -> String {
    let mut slug = String::new();
    let mut pending_dash = false;
    for character in name.chars().flat_map(char::to_lowercase) {
        if character.is_alphanumeric() {
            if pending_dash && !slug.is_empty() {
                slug.push('-');
            }
            slug.push(character);
            pending_dash = false;
            if slug.encode_utf16().count() >= 50 {
                break;
            }
        } else {
            pending_dash = true;
        }
    }
    format!("task/{}", if slug.is_empty() { "work" } else { &slug })
}

impl GitRepository {
    pub fn contains_commit(&self, commit: &str) -> bool {
        is_commit_id(commit)
            && read(
                &self.git,
                &self.root,
                ["rev-parse", "--verify", &format!("{commit}^{{commit}}")],
            )
            .is_ok_and(|found| found.trim().eq_ignore_ascii_case(commit))
    }

    pub(crate) fn github_remote(&self, name: &str) -> Option<String> {
        read(&self.git, &self.root, ["remote", "get-url", "--", name])
            .ok()
            .and_then(|remote| github_repo(remote.trim()))
    }

    pub fn inspect(folder: &Path) -> io::Result<Self> {
        let git = find_git().ok_or_else(|| not_found("Git was not found on PATH."))?;
        let input = PathBuf::from(expand_environment(&folder.to_string_lossy()));
        if !input.is_dir() {
            return Err(not_found("The repository folder is unavailable."));
        }
        let root = PathBuf::from(
            read(&git, &input, ["rev-parse", "--show-toplevel"])?.trim_end_matches(['\r', '\n']),
        );
        if !root.is_absolute() || !root.is_dir() {
            return Err(invalid("Git returned an invalid worktree path."));
        }
        let branch = read(&git, &root, ["rev-parse", "--abbrev-ref", "HEAD"])?
            .trim_end_matches(['\r', '\n'])
            .to_owned();
        let head = read(&git, &root, ["rev-parse", "--verify", "HEAD"])?
            .trim_end_matches(['\r', '\n'])
            .to_owned();
        let bases = read(
            &git,
            &root,
            ["for-each-ref", "--format=%(refname:lstrip=2)", "refs/heads"],
        )?
        .lines()
        .map(str::to_owned)
        .collect();
        let github_repository = read(&git, &root, ["remote", "get-url", "--", "origin"])
            .ok()
            .and_then(|remote| github_repo(remote.trim()));
        Ok(Self {
            git,
            root,
            branch,
            head,
            bases,
            github_repository,
        })
    }

    pub fn worktrees(folder: &Path) -> io::Result<Option<GitCheckout>> {
        let git = find_git().ok_or_else(|| not_found("Git was not found on PATH."))?;
        let output = run(
            &git,
            folder,
            ["worktree", "list", "--porcelain", "-z"],
            true,
            512 * 1024,
            Duration::from_secs(4),
        )?;
        let text = complete(output)?;
        let worktrees = parse_worktrees(&text);
        let Some(first) = worktrees.first() else {
            return Ok(None);
        };
        let name = first
            .path
            .file_name()
            .unwrap_or(first.path.as_os_str())
            .to_string_lossy()
            .into_owned();
        let available = worktrees
            .into_iter()
            .filter(|tree| !tree.bare && !tree.prunable)
            .collect::<Vec<_>>();
        let current = available
            .iter()
            .filter(|tree| nested_in(&tree.path, folder))
            .max_by_key(|tree| tree.path.as_os_str().len())
            .cloned();
        Ok(current.map(|current| GitCheckout {
            repository: name,
            current,
            worktrees: available,
        }))
    }

    pub fn default_directory(&self, branch: &str) -> PathBuf {
        let parent = self.root.parent().unwrap_or(&self.root);
        let folder = self.root.file_name().unwrap_or(OsStr::new("repository"));
        let mut worktrees = folder.to_os_string();
        worktrees.push(".worktrees");
        let normalized = branch
            .chars()
            .map(|character| {
                if character.is_control() || "<>:\"/\\|?*".contains(character) {
                    '-'
                } else {
                    character
                }
            })
            .collect::<String>();
        parent.join(worktrees).join(normalized)
    }

    pub fn create_worktree(
        &self,
        base: &str,
        branch: &str,
        destination: &Path,
    ) -> io::Result<TaskCheckout> {
        if !self.bases.iter().any(|reference| reference == base)
            || self.bases.iter().any(|reference| reference == branch)
            || branch.starts_with('-')
        {
            return Err(invalid(
                "Choose an existing base branch and an unused task branch.",
            ));
        }
        if !destination.is_absolute() {
            return Err(invalid("Choose an absolute worktree directory."));
        }
        let directory = std::path::absolute(destination)?;
        let parent = directory
            .parent()
            .ok_or_else(|| invalid("Choose a folder for the worktree."))?;
        match directory.symlink_metadata() {
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "The worktree destination already exists.",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
        read(
            &self.git,
            &self.root,
            ["check-ref-format", &format!("refs/heads/{branch}")],
        )?;
        let commit = read(
            &self.git,
            &self.root,
            ["rev-parse", "--verify", &format!("refs/heads/{base}")],
        )?
        .trim_end_matches(['\r', '\n'])
        .to_owned();
        if !is_commit_id(&commit) {
            return Err(invalid("Git returned an invalid base commit."));
        }
        let metadata = read(&self.git, &self.root, ["rev-parse", "--git-common-dir"])?;
        let common = self.root.join(metadata.trim_end_matches(['\r', '\n']));
        if nested_in(&common, &directory) {
            return Err(invalid("The destination is inside Git metadata."));
        }
        std::fs::create_dir_all(parent)?;
        let args = [
            "worktree".into(),
            "add".into(),
            "-b".into(),
            branch.into(),
            "--".into(),
            directory.as_os_str().to_os_string(),
            OsString::from(&commit),
        ];
        let output = run(&self.git, &self.root, args, false, 4096, CHECKOUT_TIMEOUT)?;
        require_success(&output)?;
        Ok(TaskCheckout {
            branch: branch.into(),
            directory,
            base_commit: commit,
        })
    }
}

impl TaskCheckout {
    pub fn changes(&self) -> io::Result<Vec<WorktreeChange>> {
        worktree_changes(&self.directory, Some(&self.base_commit))
    }

    pub fn diff(&self, change: &WorktreeChange, complete_patch: bool) -> io::Result<DiffPreview> {
        worktree_diff(
            &self.directory,
            change,
            Some(&self.base_commit),
            complete_patch,
        )
    }
}

pub fn worktree_changes(directory: &Path, base: Option<&str>) -> io::Result<Vec<WorktreeChange>> {
    let git = find_git().ok_or_else(|| not_found("Git was not found on PATH."))?;
    let reference = base.filter(|commit| is_commit_id(commit)).unwrap_or("HEAD");
    let tracked = run(
        &git,
        directory,
        [
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--find-renames",
            "--name-status",
            "-z",
            reference,
        ],
        true,
        OUTPUT_LIMIT,
        READ_TIMEOUT,
    )?;
    let raw = complete(tracked)?;
    let untracked = run(
        &git,
        directory,
        ["ls-files", "--others", "--exclude-standard", "-z"],
        true,
        OUTPUT_LIMIT,
        READ_TIMEOUT,
    )?;
    let untracked = complete(untracked)?;
    let mut changes = BTreeMap::new();
    for change in parse_changes(&raw)? {
        changes.entry(change.path.clone()).or_insert(change);
    }
    for path in untracked
        .split_terminator('\0')
        .filter(|path| !path.is_empty())
    {
        changes
            .entry(path.into())
            .or_insert_with(|| WorktreeChange {
                path: path.into(),
                is_new: true,
                untracked: true,
                original_path: None,
                deleted: false,
            });
    }
    Ok(changes.into_values().collect())
}

pub fn worktree_diff(
    directory: &Path,
    change: &WorktreeChange,
    base: Option<&str>,
    complete_patch: bool,
) -> io::Result<DiffPreview> {
    let git = find_git().ok_or_else(|| not_found("Git was not found on PATH."))?;
    working_path(directory, &change.path)?;
    if let Some(original) = &change.original_path {
        working_path(directory, original)?;
    }
    let limit = if complete_patch {
        OUTPUT_LIMIT
    } else {
        PREVIEW_LIMIT
    };
    let output = if change.untracked {
        let output = run(
            &git,
            directory,
            [
                "diff",
                "--no-index",
                "--no-ext-diff",
                "--no-textconv",
                "--no-color",
                "--",
                "/dev/null",
                &change.path,
            ],
            true,
            limit,
            READ_TIMEOUT,
        )?;
        if output.status.code() != Some(1) || output.stdout.is_empty() {
            require_success(&output)?;
        }
        output
    } else {
        let reference = base.filter(|commit| is_commit_id(commit)).unwrap_or("HEAD");
        let mut args = vec![
            "--literal-pathspecs",
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            reference,
            "--",
            &change.path,
        ];
        if let Some(original) = &change.original_path {
            args.push(original);
        }
        let output = run(&git, directory, args, true, limit, READ_TIMEOUT)?;
        require_success(&output)?;
        output
    };
    if output.truncated && complete_patch {
        return Err(invalid("The complete patch exceeds the size limit."));
    }
    Ok(DiffPreview {
        text: String::from_utf8_lossy(&output.stdout).into_owned(),
        truncated: output.truncated,
    })
}

pub fn worktree_baseline(
    directory: &Path,
    change: &WorktreeChange,
    base: Option<&str>,
) -> io::Result<Option<Vec<u8>>> {
    if change.is_new && change.original_path.is_none() {
        return Ok(Some(Vec::new()));
    }
    let git = find_git().ok_or_else(|| not_found("Git was not found on PATH."))?;
    let reference = base.filter(|commit| is_commit_id(commit)).unwrap_or("HEAD");
    let path = change.original_path.as_deref().unwrap_or(&change.path);
    working_path(directory, path)?;
    let output = run(
        &git,
        directory,
        ["cat-file", "blob", &format!("{reference}:{path}")],
        true,
        2 * 1024 * 1024,
        READ_TIMEOUT,
    )?;
    require_success(&output)?;
    Ok((!output.truncated).then_some(output.stdout))
}

fn parse_worktrees(text: &str) -> Vec<GitWorktree> {
    let mut entries = Vec::new();
    let mut current: Option<GitWorktree> = None;
    for field in text.split('\0') {
        if field.is_empty() || field.starts_with("worktree ") {
            if let Some(tree) = current.take() {
                entries.push(tree);
            }
            if let Some(path) = field.strip_prefix("worktree ") {
                current = Some(GitWorktree {
                    path: path.into(),
                    branch: String::new(),
                    head: String::new(),
                    bare: false,
                    prunable: false,
                });
            }
        } else if let Some(tree) = &mut current {
            if let Some(branch) = field.strip_prefix("branch refs/heads/") {
                tree.branch = branch.into();
            } else if let Some(head) = field.strip_prefix("HEAD ") {
                tree.head = head.into();
            } else if field == "bare" {
                tree.bare = true;
            } else if field.starts_with("prunable") {
                tree.prunable = true;
            }
        }
    }
    if let Some(tree) = current {
        entries.push(tree);
    }
    entries
}

fn parse_changes(text: &str) -> io::Result<Vec<WorktreeChange>> {
    let mut fields = text.split_terminator('\0');
    let mut changes = Vec::new();
    while let Some(status) = fields.next() {
        let code = status
            .as_bytes()
            .first()
            .copied()
            .ok_or_else(|| invalid("Git returned an empty change record."))?;
        let extract = |field: Option<&str>| {
            field
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
                .ok_or_else(|| invalid("Git returned an incomplete change record."))
        };
        let first = extract(fields.next())?;
        let (path, original_path) = match code {
            b'R' | b'C' => (extract(fields.next())?, Some(first)),
            _ => (first, None),
        };
        changes.push(WorktreeChange {
            path,
            is_new: matches!(code, b'A' | b'C'),
            untracked: false,
            original_path,
            deleted: code == b'D',
        });
    }
    Ok(changes)
}

fn resolve_future(path: &Path) -> PathBuf {
    let mut remaining = Vec::new();
    let mut cursor = path;
    loop {
        if let Ok(existing) = cursor.canonicalize() {
            let mut result = existing;
            result.extend(remaining.into_iter().rev());
            return result;
        }
        let Some((parent, name)) = cursor.parent().zip(cursor.file_name()) else {
            return path.to_owned();
        };
        remaining.push(name);
        cursor = parent;
    }
}

fn nested_in(root: &Path, path: &Path) -> bool {
    let root = resolve_future(root);
    let path = resolve_future(path);
    if cfg!(windows) {
        let root = root.to_string_lossy().to_lowercase();
        let path = path.to_string_lossy().to_lowercase();
        path == root
            || path
                .strip_prefix(root.trim_end_matches('\\'))
                .is_some_and(|tail| tail.starts_with('\\'))
    } else {
        path.starts_with(root)
    }
}

pub(crate) fn working_path(directory: &Path, relative: &str) -> io::Result<PathBuf> {
    if relative.is_empty()
        || relative.split('/').any(|part| {
            matches!(part, "" | "." | "..")
                || part.contains(['\0', '\\', ':', '<', '>', '"', '|', '?', '*'])
        })
    {
        return Err(invalid("Git returned an unsafe worktree path."));
    }
    let path = Path::new(relative);
    if path
        .components()
        .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(invalid("The change path is not inside the worktree."));
    }
    let joined = directory.join(path);
    if !nested_in(directory, &joined) {
        return Err(invalid("The change path resolves outside the worktree."));
    }
    Ok(joined)
}

fn github_repo(remote: &str) -> Option<String> {
    let url = url::Url::parse(remote).ok();
    let repository = if let Some(prefix) = remote.get(..15)
        && prefix.eq_ignore_ascii_case("git@github.com:")
    {
        &remote[15..]
    } else {
        let url = url.as_ref()?;
        if !matches!(url.scheme(), "https" | "ssh")
            || !url
                .host_str()
                .is_some_and(|host| host.eq_ignore_ascii_case("github.com"))
            || url.port().is_some()
            || url.password().is_some()
            || !(url.username().is_empty() || url.scheme() == "ssh" && url.username() == "git")
        {
            return None;
        }
        url.path().trim_matches('/')
    };
    let (owner, name) = repository.trim_end_matches('/').split_once('/')?;
    let name = name.strip_suffix(".git").unwrap_or(name);
    (valid_github_name(owner) && valid_github_name(name)).then(|| format!("{owner}/{name}"))
}

pub(crate) struct Output {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    stderr: Vec<u8>,
    pub truncated: bool,
}

fn read(
    git: &Path,
    directory: &Path,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
) -> io::Result<String> {
    complete(run(
        git,
        directory,
        args,
        true,
        PREVIEW_LIMIT,
        READ_TIMEOUT,
    )?)
}

fn complete(output: Output) -> io::Result<String> {
    require_success(&output)?;
    if output.truncated {
        return Err(invalid("Git returned more data than the size limit."));
    }
    String::from_utf8(output.stdout)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

fn require_success(output: &Output) -> io::Result<()> {
    if output.status.success() {
        return Ok(());
    }
    let reason = String::from_utf8_lossy(&output.stderr);
    if reason.trim().is_empty() {
        Err(io::Error::other(format!(
            "Git exited with {}.",
            output.status
        )))
    } else {
        Err(io::Error::other(format!("Git: {}", reason.trim())))
    }
}

fn run(
    git: &Path,
    directory: &Path,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    read_only: bool,
    limit: usize,
    time: Duration,
) -> io::Result<Output> {
    if !directory.is_dir() {
        return Err(not_found("The worktree folder is unavailable."));
    }
    let mut command = Command::new(git);
    command.current_dir(directory);
    command.args(["-c", "core.fsmonitor=false", "--no-pager"]);
    for variable in GIT_ENVIRONMENT {
        command.env_remove(variable);
    }
    command
        .env("GH_PROMPT_DISABLED", "1")
        .env("GIT_TERMINAL_PROMPT", "0");
    if read_only {
        command.env("GIT_OPTIONAL_LOCKS", "0");
    }
    command.args(args);
    bounded_output(&mut command, limit, time)
}

pub(crate) fn bounded_output(
    command: &mut Command,
    limit: usize,
    time: Duration,
) -> io::Result<Output> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows::Win32::System::Threading::CREATE_NO_WINDOW;
        command.creation_flags(CREATE_NO_WINDOW.0);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn()?;
    let result = collect(&mut child, limit, Instant::now() + time);
    if result.is_err() && child.try_wait().ok().flatten().is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

#[cfg(windows)]
fn collect(child: &mut Child, limit: usize, deadline: Instant) -> io::Result<Output> {
    let mut stdout = child.stdout.take().expect("Git stdout is piped");
    let mut stderr = child.stderr.take().expect("Git stderr is piped");
    let mut out = BoundedBuffer::new(limit);
    let mut err = BoundedBuffer::new(4096);
    loop {
        let out_pending = drain_ready(&mut stdout, &mut out)?;
        let err_pending = drain_ready(&mut stderr, &mut err)?;
        if let Some(status) = child.try_wait()?
            && !out_pending
            && !err_pending
        {
            // An exited process can have just written data. Drain one final time
            // before closing the pipes even if an inherited writer remains open.
            if !drain_ready(&mut stdout, &mut out)? && !drain_ready(&mut stderr, &mut err)? {
                return Ok(Output {
                    status,
                    stdout: out.bytes,
                    stderr: err.bytes,
                    truncated: out.truncated,
                });
            }
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "The background command timed out.",
            ));
        }
        if !out_pending && !err_pending {
            std::thread::sleep(Duration::from_millis(8));
        }
    }
}

#[cfg(windows)]
fn drain_ready(
    pipe: &mut (impl Read + std::os::windows::io::AsRawHandle),
    buffer: &mut BoundedBuffer,
) -> io::Result<bool> {
    let mut batch = [0; 8192];
    for _ in 0..32 {
        let available = crate::win32::available_pipe_bytes(pipe)?.min(batch.len());
        if available == 0 {
            return Ok(false);
        }
        let count = pipe.read(&mut batch[..available])?;
        if count == 0 {
            return Ok(false);
        }
        buffer.extend(&batch[..count]);
    }
    Ok(true)
}

#[cfg(not(windows))]
fn collect(child: &mut Child, limit: usize, deadline: Instant) -> io::Result<Output> {
    use std::sync::mpsc::{self, Receiver};

    fn reader(
        mut reader: impl Read + Send + 'static,
        limit: usize,
    ) -> Receiver<io::Result<BoundedBuffer>> {
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let mut buffer = BoundedBuffer::new(limit);
            let mut chunk = [0; 8192];
            let result = loop {
                match reader.read(&mut chunk) {
                    Ok(0) => break Ok(buffer),
                    Ok(length) => buffer.extend(&chunk[..length]),
                    Err(error) => break Err(error),
                }
            };
            let _ = sender.send(result);
        });
        receiver
    }
    let stdout = reader(child.stdout.take().expect("Git stdout is piped"), limit);
    let stderr = reader(child.stderr.take().expect("Git stderr is piped"), 4096);
    let elapsed = || io::Error::new(io::ErrorKind::TimedOut, "The background command timed out.");
    loop {
        if let Some(status) = child.try_wait()? {
            let stdout = stdout
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .map_err(|_| elapsed())??;
            let stderr = stderr
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .map_err(|_| elapsed())??;
            return Ok(Output {
                status,
                stdout: stdout.bytes,
                stderr: stderr.bytes,
                truncated: stdout.truncated,
            });
        }
        if Instant::now() >= deadline {
            return Err(elapsed());
        }
        std::thread::sleep(Duration::from_millis(8));
    }
}

struct BoundedBuffer {
    bytes: Vec<u8>,
    limit: usize,
    truncated: bool,
}

impl BoundedBuffer {
    fn new(limit: usize) -> Self {
        Self {
            bytes: Vec::new(),
            limit,
            truncated: false,
        }
    }

    fn extend(&mut self, input: &[u8]) {
        let remaining = self.limit.saturating_sub(self.bytes.len());
        let kept = input.len().min(remaining);
        self.truncated |= kept != input.len();
        self.bytes.extend_from_slice(&input[..kept]);
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn not_found(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, message)
}
