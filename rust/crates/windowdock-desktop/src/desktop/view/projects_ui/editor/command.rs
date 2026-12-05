use std::{
    cell::RefCell,
    collections::HashSet,
    io,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
};

use windowdock_agent::{Provider, SavedAgentSession};
use windowdock_l10n::Locale;
use windowdock_projects::{
    EnvironmentEntry, GitRepository, ProjectCommand, expand_environment, parse_issue_link,
};
use windows_sys::Win32::{Foundation::HWND, UI::WindowsAndMessaging::LBN_DBLCLK};

use super::{LIST, STATUS, required_value, status_label};
use crate::desktop::{
    dialogs::{DialogTemplate, pick_directory, pick_local_file},
    view::dialog_widgets::{self as widgets, Dialog, Event, OK},
};

const NAME: u16 = 200;
const PROGRAM: u16 = 201;
const ARGUMENTS: u16 = 202;
const DIRECTORY: u16 = 203;
const TITLE: u16 = 204;
const HOOK: u16 = 205;
const PROCESS: u16 = 206;
const REUSE_TITLE: u16 = 207;
const RESUME: u16 = 208;
const ENV: u16 = 209;
const ISSUE: u16 = 210;
const SESSION: u16 = 211;
const PICK_PROGRAM: u16 = 212;
const PICK_FOLDER: u16 = 213;
const PICK_WORKTREE: u16 = 214;

pub(super) fn edit_command(
    owner: HWND,
    locale: Locale,
    command: ProjectCommand,
    sessions: &[SavedAgentSession],
) -> io::Result<Option<ProjectCommand>> {
    let mut template = DialogTemplate::new(locale.get("ProjectDialogs.ProjectCommand"), [464, 354]);
    field(
        &mut template,
        locale,
        NAME,
        "WorkspaceSession.PanelName",
        [10, 8, 217],
    );
    widgets::label(
        &mut template,
        [236, 8, 218, 10],
        locale.get("ProjectDialogs.AutomaticHookSetup"),
    );
    widgets::combo(&mut template, HOOK, [236, 19, 218, 138]);
    field(
        &mut template,
        locale,
        PROGRAM,
        "ProjectDialogs.Program",
        [10, 42, 390],
    );
    widgets::button(
        &mut template,
        PICK_PROGRAM,
        [406, 53, 48, 16],
        locale.get("BackgroundWindow.Browse"),
    );
    field(
        &mut template,
        locale,
        ARGUMENTS,
        "ProjectDialogs.Arguments",
        [10, 76, 444],
    );
    field(
        &mut template,
        locale,
        DIRECTORY,
        "ProjectDialogs.WorkingFolder",
        [10, 110, 291],
    );
    widgets::button(
        &mut template,
        PICK_FOLDER,
        [307, 121, 48, 16],
        locale.get("BackgroundWindow.Browse"),
    );
    widgets::button(
        &mut template,
        PICK_WORKTREE,
        [361, 121, 93, 16],
        locale.get("Git.ChooseWorktree"),
    );
    field(
        &mut template,
        locale,
        TITLE,
        "ProjectDialogs.TitlePattern",
        [10, 144, 217],
    );
    field(
        &mut template,
        locale,
        ISSUE,
        "TaskFlow.IssueOptional",
        [236, 144, 218],
    );
    field(
        &mut template,
        locale,
        PROCESS,
        "Workflow.ReuseProcess",
        [10, 178, 217],
    );
    field(
        &mut template,
        locale,
        REUSE_TITLE,
        "Workflow.ReuseTitle",
        [236, 178, 218],
    );
    field(
        &mut template,
        locale,
        RESUME,
        "Workflow.ResumeArguments",
        [10, 212, 444],
    );
    widgets::label(
        &mut template,
        [10, 246, 217, 10],
        locale.get("ProjectDialogs.Environment"),
    );
    widgets::multiline(&mut template, ENV, [10, 257, 217, 64]);
    if !sessions.is_empty() {
        widgets::label(
            &mut template,
            [236, 246, 218, 10],
            locale.get("RecoveryReport.SavedConversation"),
        );
        widgets::combo(&mut template, SESSION, [236, 257, 218, 113]);
    }
    let y = if sessions.is_empty() { 246 } else { 279 };
    widgets::label(
        &mut template,
        [236, y, 218, 38],
        locale.get("ProjectDialogs.OneKEYValueVariablePerLineAgentId"),
    );
    if sessions.is_empty() {
        widgets::label(
            &mut template,
            [236, 285, 218, 35],
            locale.get("ProjectDialogs.HooksAreConfiguredBeforeLaunchExistingHooks"),
        );
    }
    status_label(&mut template, 326, 269);
    widgets::footer(
        &mut template,
        locale,
        330,
        locale.get("BackgroundWindow.Save"),
    );

    let hooks = hook_options(locale, &command.integration_id);
    let result = RefCell::new(None);
    widgets::show(owner, template, &|dialog, event| match event {
        Event::Init => fill(dialog, &command, &hooks, sessions, locale),
        Event::Command {
            id: PICK_PROGRAM, ..
        } => set_path(
            dialog,
            PROGRAM,
            pick_local_file(
                dialog.hwnd(),
                locale.get("ProjectDialogs.Program"),
                locale.get("ProjectDialogs.Program"),
                "*.exe;*.com;*.cmd;*.bat;*.ps1;*.lnk",
                None,
            ),
        ),
        Event::Command {
            id: PICK_FOLDER, ..
        } => set_path(
            dialog,
            DIRECTORY,
            pick_directory(dialog.hwnd(), locale.get("EditorWindow.ProjectFolder")),
        ),
        Event::Command {
            id: PICK_WORKTREE, ..
        } => set_path(
            dialog,
            DIRECTORY,
            choose_worktree(dialog.hwnd(), locale, &dialog.text(DIRECTORY, 4096)),
        ),
        Event::Command { id: OK, .. } => {
            if let Ok(updated) = read_command(dialog, locale, command.clone(), &hooks, sessions) {
                result.replace(Some(updated));
                dialog.done();
            }
        }
        _ => {}
    })?;
    Ok(result.into_inner())
}

fn field(template: &mut DialogTemplate, locale: Locale, id: u16, label: &str, position: [u16; 3]) {
    let [x, y, width] = position;
    widgets::label(template, [x, y, width, 10], locale.get(label));
    widgets::input(template, id, [x, y + 11, width, 15]);
}

fn fill(
    dialog: Dialog,
    command: &ProjectCommand,
    hooks: &[(&str, &str)],
    sessions: &[SavedAgentSession],
    locale: Locale,
) {
    for (id, value, limit) in [
        (NAME, command.name.as_str(), 255),
        (PROGRAM, &command.executable, 4096),
        (ARGUMENTS, &command.arguments, 32_767),
        (DIRECTORY, &command.directory, 4096),
        (TITLE, &command.title_pattern, 4096),
        (PROCESS, &command.reuse_process, 255),
        (REUSE_TITLE, &command.reuse_title, 4096),
        (RESUME, &command.resume_arguments, 32_767),
        (
            ISSUE,
            command.task_issue_url.as_deref().unwrap_or_default(),
            4096,
        ),
    ] {
        dialog.edit(id, value, limit);
    }
    let environment = command
        .environment
        .iter()
        .map(|variable| format!("{}={}", variable.key, variable.value))
        .collect::<Vec<_>>()
        .join("\r\n");
    dialog.edit(ENV, &environment, 32_767);
    let hook_index = hooks
        .iter()
        .position(|(id, _)| *id == command.integration_id)
        .unwrap_or_default();
    dialog.options(HOOK, hooks.iter().map(|(_, label)| label), hook_index);
    if !sessions.is_empty() {
        let session_index = sessions
            .iter()
            .position(|session| Some(&session.key) == command.resume_session_key.as_ref())
            .map_or(0, |index| index + 1);
        let auto = locale.get("MainWindowCommands.Automatic").to_owned();
        dialog.options(
            SESSION,
            std::iter::once(auto).chain(
                sessions
                    .iter()
                    .map(|session| format!("{} · {}", session.provider.name(), session.id)),
            ),
            session_index,
        );
    }
}

fn hook_options(locale: Locale, current: &str) -> Vec<(&str, &str)> {
    let mut hooks = vec![
        ("", locale.get("ProjectDialogs.DoNotConfigure")),
        (
            "auto",
            locale.get("ProjectDialogs.DetectAgentAutomatically"),
        ),
    ];
    hooks.extend(Provider::ALL.map(|provider| (provider.as_str(), provider.name())));
    if !hooks.iter().any(|(id, _)| *id == current) {
        hooks.push((current, current));
    }
    hooks
}

fn read_command(
    dialog: Dialog,
    locale: Locale,
    mut command: ProjectCommand,
    hooks: &[(&str, &str)],
    sessions: &[SavedAgentSession],
) -> Result<ProjectCommand, ()> {
    let name = dialog.text(NAME, 255);
    let program = dialog.text(PROGRAM, 4096);
    for (id, value, label) in [
        (NAME, &name, "WorkspaceSession.PanelName"),
        (PROGRAM, &program, "ProjectDialogs.Program"),
    ] {
        if value.trim().is_empty() {
            dialog.set_text(STATUS, &required_value(locale, label));
            dialog.focus(id);
            return Err(());
        }
    }
    let environment = match parse_environment(&dialog.text(ENV, 32_767), &command.environment) {
        Ok(environment) => environment,
        Err(None) => {
            dialog.set_text(
                STATUS,
                locale.get("ProjectDialogs.VariablesMustUseTheKEYValueFormat"),
            );
            dialog.focus(ENV);
            return Err(());
        }
        Err(Some(key)) => {
            dialog.set_text(
                STATUS,
                &locale
                    .get("ProjectDialogs.InvalidOrDuplicateVariableName")
                    .replace("{0}", &key),
            );
            dialog.focus(ENV);
            return Err(());
        }
    };
    let arguments = dialog.text(ARGUMENTS, 32_767);
    let resume = dialog.text(RESUME, 32_767);
    let program = program.trim();
    if Path::new(&expand_environment(program))
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"))
        && (!arguments.trim().is_empty() || !resume.trim().is_empty() || !environment.is_empty())
    {
        dialog.set_text(STATUS, locale.get("Git.ShortcutOwnSettings"));
        return Err(());
    }
    let issue = dialog.text(ISSUE, 4096);
    let issue = issue.trim();
    command.task_issue_url = if issue.is_empty() {
        None
    } else if let Some(link) = parse_issue_link(issue) {
        Some(link.url.to_string())
    } else {
        dialog.set_text(STATUS, locale.get("TaskFlow.InvalidIssue"));
        dialog.focus(ISSUE);
        return Err(());
    };
    command.name = name.trim().into();
    command.executable = program.into();
    command.arguments = arguments;
    command.directory = dialog.text(DIRECTORY, 4096).trim().into();
    command.title_pattern = dialog.text(TITLE, 4096).trim().into();
    command.reuse_process = dialog.text(PROCESS, 255).trim().into();
    command.reuse_title = dialog.text(REUSE_TITLE, 4096).trim().into();
    command.resume_arguments = resume;
    command.environment = environment;
    command.integration_id = dialog
        .choice(HOOK)
        .and_then(|index| hooks.get(index))
        .map_or("", |(id, _)| id)
        .to_owned();
    if !sessions.is_empty() {
        command.resume_session_key = dialog
            .choice(SESSION)
            .and_then(|index| index.checked_sub(1))
            .and_then(|index| sessions.get(index))
            .map(|session| session.key.clone());
    }
    Ok(command)
}

fn parse_environment(
    text: &str,
    old: &[EnvironmentEntry],
) -> Result<Vec<EnvironmentEntry>, Option<String>> {
    let mut keys = HashSet::new();
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let (key, value) = line.split_once('=').ok_or(None)?;
            let key = key.trim();
            let extra = old
                .iter()
                .find(|variable| variable.key.eq_ignore_ascii_case(key))
                .map(|entry| entry.extra.clone())
                .unwrap_or_default();
            let entry = EnvironmentEntry {
                key: key.into(),
                value: value.into(),
                extra,
            };
            if !entry.valid() || !keys.insert(key.to_ascii_lowercase()) {
                return Err(Some(key.chars().take(80).collect()));
            }
            Ok(entry)
        })
        .collect()
}

fn set_path(dialog: Dialog, field: u16, result: io::Result<Option<PathBuf>>) {
    match result {
        Ok(Some(path)) => {
            dialog.set_text(field, &path.to_string_lossy());
            dialog.set_text(STATUS, "");
        }
        Ok(None) => {}
        Err(error) => dialog.set_text(STATUS, &error.to_string()),
    }
}

fn choose_worktree(owner: HWND, locale: Locale, folder: &str) -> io::Result<Option<PathBuf>> {
    let folder = PathBuf::from(expand_environment(folder.trim()));
    let folder = if folder.is_dir() {
        folder
    } else {
        let Some(folder) = pick_directory(owner, locale.get("EditorWindow.ProjectFolder"))? else {
            return Ok(None);
        };
        folder
    };
    let (send, receive) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("windowdock-worktrees".into())
        .spawn(move || {
            let _ = send.send(GitRepository::worktrees(&folder));
        })?;
    let mut template = DialogTemplate::new(locale.get("Git.ChooseWorktree"), [464, 205]);
    widgets::label(
        &mut template,
        [10, 8, 444, 18],
        locale.get("Git.SelectWorktree"),
    );
    widgets::list(&mut template, LIST, [10, 29, 444, 142], false);
    status_label(&mut template, 177, 270);
    widgets::footer(&mut template, locale, 180, locale.get("Workflow.Open"));
    let worktrees = RefCell::new(Vec::new());
    let result = RefCell::new(None);
    widgets::show(owner, template, &|dialog, event| match event {
        Event::Init => {
            dialog.set_text(STATUS, locale.get("Git.Loading"));
            dialog.enable(OK, false);
            dialog.tick(100);
        }
        Event::Tick => match receive.try_recv() {
            Ok(Ok(Some(checkout))) => {
                let ready = checkout
                    .worktrees
                    .into_iter()
                    .filter(|tree| !tree.bare && !tree.prunable && tree.path.is_dir())
                    .collect::<Vec<_>>();
                dialog.rows(
                    LIST,
                    ready
                        .iter()
                        .map(|tree| format!("{} · {}", tree.label(), tree.path.display())),
                    false,
                );
                dialog.set_text(
                    STATUS,
                    if ready.is_empty() {
                        locale.get("Git.NoWorktrees")
                    } else {
                        ""
                    },
                );
                dialog.enable(OK, !ready.is_empty());
                worktrees.replace(ready);
            }
            Ok(Ok(None)) => dialog.set_text(STATUS, locale.get("Git.NoWorktrees")),
            Ok(Err(error)) => dialog.set_text(STATUS, &error.to_string()),
            Err(_) => {}
        },
        Event::Command { id, code } if id == OK || id == LIST && u32::from(code) == LBN_DBLCLK => {
            let ready = worktrees.borrow();
            if let Some(tree) = dialog
                .selected(LIST, false)
                .first()
                .and_then(|index| ready.get(*index))
            {
                result.replace(Some(tree.path.clone()));
                dialog.done();
            }
        }
        _ => {}
    })?;
    Ok(result.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn environment_preserves_values_and_rejects_case_insensitive_duplicates() {
        let entries = parse_environment(" PATH =a=b\r\nEMPTY=\r\nSPACE= x ", &[]).unwrap();
        assert_eq!(entries[0].key, "PATH");
        assert_eq!(entries[0].value, "a=b");
        assert_eq!(entries[1].value, "");
        assert_eq!(entries[2].value, " x ");
        assert_eq!(
            parse_environment("Path=x\nPATH=y", &[]),
            Err(Some("PATH".into()))
        );
        assert_eq!(parse_environment("MISSING", &[]), Err(None));
    }
}
