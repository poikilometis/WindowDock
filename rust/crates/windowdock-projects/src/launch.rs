use std::collections::HashSet;
use std::ffi::OsStr;
use std::io;
use std::path::{Component, Path, PathBuf};

use windowdock_agent::{Provider, ResumeExpectation, SavedAgentSession, valid_session_key};
use windowdock_profile::{SavedPanel, new_id, now_utc_ticks};

use crate::models::{direct_provider, is_shortcut_path, validate_shortcut};
use crate::{EnvironmentEntry, ProcessIdentity, ProjectCommand, ProjectProfile};

#[derive(Clone, Debug)]
pub struct LaunchContext {
    pub windowdock_exe: PathBuf,
    pub profile_dir: PathBuf,
    pub working_directory: PathBuf,
    pub workspace_id: Option<String>,
    pub previous_windows: HashSet<i64>,
}

impl LaunchContext {
    pub fn new(
        windowdock_exe: impl Into<PathBuf>,
        profile_dir: impl Into<PathBuf>,
    ) -> io::Result<Self> {
        Ok(Self {
            windowdock_exe: std::path::absolute(windowdock_exe.into())?,
            profile_dir: std::path::absolute(profile_dir.into())?,
            working_directory: std::env::current_dir()?,
            workspace_id: None,
            previous_windows: HashSet::new(),
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ResumeChoice {
    #[default]
    Normal,
    Configured,
    SavedSession(String),
    Fresh,
}

#[derive(Debug)]
pub struct PreparedLaunch {
    pub(crate) program: PathBuf,
    pub(crate) arguments: String,
    pub(crate) directory: PathBuf,
    pub(crate) keep_shortcut_directory: bool,
    pub(crate) is_shortcut: bool,
    pub(crate) provider_shim: bool,
    pub(crate) opencode_standalone: bool,
    pub(crate) integration: Option<Provider>,
    pub(crate) token: String,
    pub(crate) project_id: String,
    pub(crate) command_id: String,
    pub(crate) workspace_id: String,
    pub(crate) alias: String,
    pub(crate) title_pattern: String,
    pub(crate) saved_role: Option<String>,
    pub(crate) expected: Option<SavedAgentSession>,
    pub(crate) fresh: bool,
    pub(crate) environment: Vec<EnvironmentEntry>,
    pub(crate) context: LaunchContext,
}

impl PreparedLaunch {
    pub fn program(&self) -> &Path {
        &self.program
    }

    pub fn arguments(&self) -> &str {
        &self.arguments
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn hook_setup(&self) -> Option<Provider> {
        self.integration
    }
}

#[derive(Clone, Debug)]
pub struct StartedLaunch {
    pub token: String,
    pub project_id: String,
    pub command_id: String,
    pub workspace_id: String,
    pub alias: String,
    pub title_pattern: String,
    pub directory: PathBuf,
    pub process: Option<ProcessIdentity>,
    pub resume: Option<ResumeExpectation>,
    pub saved_role: Option<String>,
    pub previous_windows: HashSet<i64>,
    pub fresh_conversation: bool,
    pub launched_from_shortcut: bool,
    pub deadline: std::time::Instant,
}

/// Validate a saved launcher and prepare an independent process or shortcut.
pub fn prepare_launch(
    project: &ProjectProfile,
    command: &ProjectCommand,
    context: &LaunchContext,
    saved: Option<&SavedPanel>,
    choice: ResumeChoice,
) -> io::Result<PreparedLaunch> {
    if project.id.is_empty() || command.id.is_empty() {
        return Err(invalid(
            "The launcher is missing a saved project or command ID.",
        ));
    }
    let executable = expand_environment(command.executable.trim());
    if executable.is_empty() || executable.contains('\0') {
        return Err(invalid("Choose an executable for this launcher."));
    }
    let requested = Path::new(&executable);
    let shortcut = extension(requested, "lnk");
    let configured_directory = expand_environment(&command.directory);
    if configured_directory.contains('\0') {
        return Err(invalid("The working folder contains an invalid character."));
    }
    let keep_shortcut_directory = shortcut && configured_directory.trim().is_empty();
    let directory = if configured_directory.trim().is_empty() {
        std::path::absolute(&context.working_directory)?
    } else {
        std::path::absolute(Path::new(&configured_directory))?
    };
    if !directory.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "The launcher working folder is unavailable.",
        ));
    }
    if shortcut {
        if !cfg!(windows) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Windows shortcuts require Windows.",
            ));
        }
        validate_shortcut(requested)?;
        if !command.arguments.trim().is_empty()
            || !command.resume_arguments.trim().is_empty()
            || command.environment.iter().any(EnvironmentEntry::valid)
        {
            return Err(invalid(
                "A Windows shortcut uses its own arguments and environment.",
            ));
        }
    }

    let direct = direct_provider(requested);
    let integration = if command.integration_id.trim().is_empty() {
        None
    } else {
        if configured_directory.trim().is_empty() {
            return Err(invalid(
                "Choose an explicit working folder for automatic hook setup.",
            ));
        }
        Some(
            command
                .hook_provider()
                .ok_or_else(|| invalid("Choose a supported provider for automatic hook setup."))?,
        )
    };
    let (arguments, expected, generated) = resume_arguments(
        command,
        saved,
        &choice,
        &directory,
        direct,
        integration,
        shortcut,
    )?;
    if arguments.contains('\0') {
        return Err(invalid("Launcher arguments contain an invalid character."));
    }
    let opencode_standalone =
        direct == Some(Provider::OpenCode) && is_opencode_standalone(&arguments);
    let allow_shim = generated || opencode_standalone;
    let program = if shortcut {
        requested.into()
    } else {
        resolve_program(requested, &directory, allow_shim)?
    };
    let provider_shim = cfg!(windows)
        && ["ps1", "cmd", "bat"]
            .iter()
            .any(|suffix| extension(&program, suffix));
    if provider_shim && !allow_shim {
        return Err(invalid(
            "Specify an executable launcher for custom script arguments.",
        ));
    }
    let token = new_id();
    let arguments = arguments.replace("{agentId}", &token);
    let title_pattern = command.title_pattern.replace("{agentId}", &token);
    Ok(PreparedLaunch {
        program,
        arguments,
        directory,
        keep_shortcut_directory,
        is_shortcut: shortcut,
        provider_shim,
        opencode_standalone,
        integration,
        token,
        project_id: project.id.clone(),
        command_id: command.id.clone(),
        workspace_id: context
            .workspace_id
            .clone()
            .unwrap_or_else(|| project.workspace_id.clone()),
        alias: command.name.clone(),
        title_pattern,
        saved_role: saved.map(|role| role.id.clone()),
        expected,
        fresh: choice == ResumeChoice::Fresh,
        environment: command
            .environment
            .iter()
            .filter(|entry| entry.valid())
            .cloned()
            .collect(),
        context: context.clone(),
    })
}

pub fn start_launch(prepared: PreparedLaunch) -> io::Result<StartedLaunch> {
    start_launch_with_setup(prepared, |_, _| {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "This launcher requires automatic hook setup.",
        ))
    })
}

/// Hook updates, when configured, must succeed before spawning the launcher.
pub fn start_launch_with_setup(
    prepared: PreparedLaunch,
    install_hooks: impl FnOnce(Provider, &Path) -> io::Result<()>,
) -> io::Result<StartedLaunch> {
    if let Some(provider) = prepared.integration {
        install_hooks(provider, &prepared.directory)?;
    }
    let started_utc = now_utc_ticks();
    let process = start_process(&prepared)?;
    let resume = prepared.expected.map(|expected| ResumeExpectation {
        expected,
        started_utc,
        launch_token: Some(prepared.token.clone()),
        is_resume_launch: true,
    });
    Ok(StartedLaunch {
        token: prepared.token,
        project_id: prepared.project_id,
        command_id: prepared.command_id,
        workspace_id: prepared.workspace_id,
        alias: prepared.alias,
        title_pattern: prepared.title_pattern,
        directory: prepared.directory,
        process,
        resume,
        saved_role: prepared.saved_role,
        previous_windows: prepared.context.previous_windows,
        fresh_conversation: prepared.fresh,
        launched_from_shortcut: prepared.is_shortcut,
        deadline: std::time::Instant::now() + std::time::Duration::from_secs(60),
    })
}

#[cfg(windows)]
fn start_process(launch: &PreparedLaunch) -> io::Result<Option<ProcessIdentity>> {
    crate::win32::start_process(launch)
}

#[cfg(not(windows))]
fn start_process(launch: &PreparedLaunch) -> io::Result<Option<ProcessIdentity>> {
    if launch.is_shortcut || launch.keep_shortcut_directory || launch.provider_shim {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "This launcher requires Windows.",
        ));
    }
    let mut command = std::process::Command::new(&launch.program);
    command.args(parse_arguments(&launch.arguments));
    configure_environment(&mut command, launch);
    let child = command.spawn()?;
    Ok(Some(ProcessIdentity {
        pid: child.id(),
        start_ticks: 0,
    }))
}

pub(crate) fn configure_environment(command: &mut std::process::Command, launch: &PreparedLaunch) {
    use windowdock_agent::{AGENT_ID_VARIABLE, PROFILE_VARIABLE};

    command.current_dir(&launch.directory);
    for variable in &launch.environment {
        command.env(&variable.key, &variable.value);
    }
    let status_script = launch
        .context
        .windowdock_exe
        .with_file_name("agent-status.ps1");
    command
        .env(AGENT_ID_VARIABLE, &launch.token)
        .env("WINDOWDOCK_EXE", &launch.context.windowdock_exe)
        .env(PROFILE_VARIABLE, &launch.context.profile_dir)
        .env("WINDOWDOCK_STATUS_SCRIPT", status_script)
        .env_remove("WINDOWDOCK_OPENCODE_STANDALONE");
    if launch.opencode_standalone {
        command.env("WINDOWDOCK_OPENCODE_STANDALONE", "1");
    }
}

fn resume_arguments(
    command: &ProjectCommand,
    saved: Option<&SavedPanel>,
    choice: &ResumeChoice,
    directory: &Path,
    direct: Option<Provider>,
    integration: Option<Provider>,
    shortcut: bool,
) -> io::Result<(String, Option<SavedAgentSession>, bool)> {
    let explicit_key = match choice {
        ResumeChoice::SavedSession(key) => Some(key.as_str()),
        ResumeChoice::Configured => None,
        _ => return Ok((command.arguments.clone(), None, false)),
    };
    let template = &command.resume_arguments;
    let selected_key = explicit_key
        .or(command.resume_session_key.as_deref())
        .filter(|key| !key.trim().is_empty());
    let raw = saved.map_or(&[][..], |panel| panel.agent_sessions.as_slice());
    let expects_conversation = explicit_key.is_some()
        || !raw.is_empty()
        || selected_key.is_some()
        || template.contains("{sessionId}");
    if !expects_conversation {
        let arguments = if template.trim().is_empty() {
            &command.arguments
        } else {
            template
        };
        return Ok((arguments.clone(), None, false));
    }

    let mut sessions =
        matching_sessions(raw, directory, direct.or(integration), selected_key).into_iter();
    let expected = sessions
        .next()
        .filter(|_| sessions.next().is_none())
        .ok_or_else(|| invalid("Choose a unique saved conversation before resuming."))?;
    let standalone =
        direct == Some(Provider::OpenCode) && command.arguments.trim() == "--standalone";
    if shortcut
        || (!template.contains("{sessionId}")
            && (!template.trim().is_empty()
                || direct.is_none()
                || (!command.arguments.trim().is_empty() && !standalone)))
    {
        return Err(invalid(
            "Use a resume launcher with a {sessionId} placeholder.",
        ));
    }
    let generated = template.trim().is_empty();
    let arguments = if generated {
        expected
            .direct_arguments(standalone)
            .ok_or_else(|| invalid("Invalid saved conversation ID."))?
    } else {
        template.replace("{sessionId}", &expected.id)
    };
    Ok((arguments, Some(expected), generated))
}

/// Conversations suitable for this launcher before choosing its resume arguments.
pub fn saved_conversations(command: &ProjectCommand, saved: &SavedPanel) -> Vec<SavedAgentSession> {
    let directory = expand_environment(&command.directory);
    let folder = if directory.trim().is_empty() {
        std::env::current_dir().unwrap_or_default()
    } else {
        PathBuf::from(directory)
    };
    matching_sessions(
        &saved.agent_sessions,
        &folder,
        command
            .direct_provider()
            .or_else(|| command.hook_provider()),
        None,
    )
}

fn matching_sessions(
    raw: &[serde_json::Value],
    directory: &Path,
    provider: Option<Provider>,
    selected_key: Option<&str>,
) -> Vec<SavedAgentSession> {
    let mut matched = HashSet::new();
    raw.iter()
        .filter_map(|value| {
            let mut session = serde_json::from_value::<SavedAgentSession>(value.clone()).ok()?;
            session.id = session.provider.conversation_id(&session.id)?;
            (valid_session_key(&session.key, session.provider)
                && selected_key.is_none_or(|key| key == session.key)
                && provider.is_none_or(|provider| provider == session.provider)
                && same_directory(directory, Path::new(&session.directory))
                && matched.insert((session.provider, session.id.clone())))
            .then_some(session)
        })
        .collect()
}

fn is_opencode_standalone(arguments: &str) -> bool {
    match arguments
        .split_ascii_whitespace()
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["--standalone"] => true,
        ["--standalone", "--session" | "-s", id] | ["--session" | "-s", id, "--standalone"] => {
            Provider::OpenCode.conversation_id(id).is_some()
        }
        _ => false,
    }
}

pub(crate) fn same_directory(left: &Path, right: &Path) -> bool {
    if left.as_os_str().is_empty() || right.as_os_str().is_empty() {
        return false;
    }
    let normalized = |path: &Path| -> io::Result<PathBuf> {
        let path = PathBuf::from(expand_environment(&path.to_string_lossy()));
        std::fs::canonicalize(&path).or_else(|_| std::path::absolute(path))
    };
    normalized(left)
        .ok()
        .zip(normalized(right).ok())
        .is_some_and(|(left, right)| {
            if cfg!(windows) {
                left.to_string_lossy().to_lowercase() == right.to_string_lossy().to_lowercase()
            } else {
                left == right
            }
        })
}

pub fn expand_environment(input: &str) -> String {
    let mut expanded = String::new();
    let mut remainder = input;
    while let Some((head, rest)) = remainder.split_once('%') {
        expanded.push_str(head);
        let Some((key, tail)) = rest.split_once('%') else {
            expanded.push('%');
            expanded.push_str(rest);
            return expanded;
        };
        if let Ok(value) = std::env::var(key) {
            expanded.push_str(&value);
        } else {
            expanded.push('%');
            expanded.push_str(key);
            expanded.push('%');
        }
        remainder = tail;
    }
    expanded.push_str(remainder);
    expanded
}

fn resolve_program(executable: &Path, directory: &Path, allow_shim: bool) -> io::Result<PathBuf> {
    if executable.is_absolute() {
        return resolve_name(executable, allow_shim);
    }
    if executable
        .components()
        .any(|component| matches!(component, Component::Prefix(_) | Component::RootDir))
    {
        return Err(invalid("Use a fully qualified executable path."));
    }
    if executable.components().count() > 1 {
        return resolve_name(&directory.join(executable), allow_shim);
    }
    let paths = std::env::var_os("PATH").unwrap_or_default();
    let mut directories = std::env::split_paths(&paths)
        .filter(|path| path.is_absolute())
        .collect::<Vec<_>>();
    if cfg!(windows)
        && let Some(root) = std::env::var_os("SystemRoot")
    {
        let system = PathBuf::from(root).join("System32");
        if system.is_absolute() {
            directories.push(system.join("WindowsPowerShell").join("v1.0"));
            directories.push(system);
        }
    }
    for directory in directories {
        if let Ok(path) = resolve_name(&directory.join(executable), allow_shim) {
            return Ok(path);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "The launcher executable was not found on PATH.",
    ))
}

fn resolve_name(path: &Path, allow_shim: bool) -> io::Result<PathBuf> {
    if cfg!(windows) && path.extension().is_none() {
        let extensions = if allow_shim {
            &["exe", "com", "cmd", "bat", "ps1"][..]
        } else {
            &["exe", "com"][..]
        };
        for suffix in extensions {
            if let Ok(found) = require_program(path.with_extension(suffix), allow_shim) {
                return Ok(found);
            }
        }
    }
    require_program(path.into(), allow_shim)
}

fn require_program(path: PathBuf, allow_shim: bool) -> io::Result<PathBuf> {
    let allowed = !cfg!(windows)
        || extension(&path, "exe")
        || extension(&path, "com")
        || (allow_shim
            && ["cmd", "bat", "ps1"]
                .iter()
                .any(|suffix| extension(&path, suffix)));
    if !allowed || !path.is_file() || is_shortcut_path(&path) {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "The launcher executable is unavailable.",
        ));
    }
    Ok(path)
}

fn extension(path: &Path, expected: &str) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case(OsStr::new(expected)))
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(not(windows))]
fn parse_arguments(arguments: &str) -> Vec<String> {
    let mut characters = arguments.chars().peekable();
    let mut results = Vec::new();
    while characters.peek().is_some() {
        if characters
            .peek()
            .is_some_and(|character| character.is_whitespace())
        {
            characters.next();
            continue;
        }
        let mut current = String::new();
        let mut quoted = false;
        while let Some(character) = characters.peek().copied() {
            if !quoted && character.is_whitespace() {
                break;
            }
            let mut escapes = 0;
            while characters.next_if_eq(&'\\').is_some() {
                escapes += 1;
            }
            if characters.next_if_eq(&'"').is_some() {
                current.extend(std::iter::repeat_n('\\', escapes / 2));
                if escapes % 2 != 0 {
                    current.push('"');
                } else if quoted && characters.next_if_eq(&'"').is_some() {
                    current.push('"');
                } else {
                    quoted = !quoted;
                }
            } else if escapes != 0 {
                current.extend(std::iter::repeat_n('\\', escapes));
            } else {
                current.push(characters.next().expect("next argument character exists"));
            }
        }
        results.push(current);
    }
    results
}
