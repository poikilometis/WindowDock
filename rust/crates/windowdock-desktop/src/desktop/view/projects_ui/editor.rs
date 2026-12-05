use std::{cell::RefCell, collections::HashSet, io};

use windowdock_agent::SavedAgentSession;
use windowdock_l10n::Locale;
use windowdock_profile::{SavedPanel, Workspace};
use windowdock_projects::{ProjectCommand, ProjectProfile};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{LBN_DBLCLK, LBN_SELCHANGE},
};

use crate::desktop::{
    dialogs::DialogTemplate,
    view::dialog_widgets::{self as widgets, Dialog, Event, OK},
};

const LIST: u16 = 100;
const ADD: u16 = 101;
const EDIT: u16 = 102;
const REMOVE: u16 = 103;
const STATUS: u16 = 104;
const NAME: u16 = 105;
const TAB: u16 = 106;
const STARTUP: u16 = 107;
const START_MISSING: u16 = 108;
const RESUME: u16 = 109;
const RETRY: u16 = 110;

mod command;
use command::edit_command;

#[derive(Clone, Copy)]
pub(super) struct OpenOptions {
    pub start_missing: bool,
    pub resume: bool,
    pub retry: bool,
}

pub(super) fn project_report(
    owner: HWND,
    locale: Locale,
    rows: impl IntoIterator<Item = String>,
) -> io::Result<()> {
    let rows = rows.into_iter().collect::<Vec<_>>();
    let mut template = DialogTemplate::new(locale.get("Workflow.ProjectReport"), [464, 205]);
    widgets::list(&mut template, LIST, [10, 10, 444, 157], false);
    widgets::button(
        &mut template,
        OK,
        [374, 180, 80, 16],
        locale.get("BasicDialogs.Close"),
    );
    widgets::show(owner, template, &|dialog, event| match event {
        Event::Init => dialog.rows(LIST, &rows, false),
        Event::Command { id: OK, .. } => dialog.done(),
        _ => {}
    })
}

pub(super) fn preview_project(
    owner: HWND,
    locale: Locale,
    project: &ProjectProfile,
    rows: impl IntoIterator<Item = String>,
    ambiguous: bool,
    can_retry: bool,
) -> io::Result<Option<OpenOptions>> {
    let rows = rows.into_iter().collect::<Vec<_>>();
    let title = locale
        .get("Workflow.OpenProject")
        .replace("{0}", &project.name);
    let mut template = DialogTemplate::new(&title, [464, 238]);
    widgets::check(
        &mut template,
        START_MISSING,
        [10, 8, 444, 14],
        locale.get("Workflow.StartMissing"),
    );
    let mut y = 24;
    let has_resume = project.commands.iter().any(|command| {
        !command.resume_arguments.trim().is_empty() || command.direct_provider().is_some()
    });
    if has_resume {
        widgets::check(
            &mut template,
            RESUME,
            [10, y, 444, 14],
            locale.get("Workflow.UseResumeArguments"),
        );
        y += 16;
    }
    if can_retry {
        widgets::check(
            &mut template,
            RETRY,
            [10, y, 444, 14],
            locale.get("Workflow.RetryUnmatched"),
        );
        y += 16;
    }
    widgets::list(&mut template, LIST, [10, y + 3, 444, 181 - y], false);
    if ambiguous {
        widgets::label(
            &mut template,
            [10, 186, 444, 25],
            locale.get("Workflow.ResolveProjectRole"),
        );
    }
    widgets::footer(&mut template, locale, 211, locale.get("Workflow.Open"));

    let result = std::cell::Cell::new(None);
    widgets::show(owner, template, &|dialog, event| match event {
        Event::Init => {
            dialog.check(START_MISSING, true);
            dialog.rows(LIST, &rows, false);
            dialog.enable(OK, !rows.is_empty());
        }
        Event::Command {
            id: START_MISSING, ..
        } => {
            let checked = dialog.checked(START_MISSING);
            if has_resume {
                dialog.enable(RESUME, checked);
            }
            if can_retry {
                dialog.enable(RETRY, checked);
            }
        }
        Event::Command { id: OK, .. } if !rows.is_empty() => {
            let start_missing = dialog.checked(START_MISSING);
            result.set(Some(OpenOptions {
                start_missing,
                resume: start_missing && has_resume && dialog.checked(RESUME),
                retry: start_missing && can_retry && dialog.checked(RETRY),
            }));
            dialog.done();
        }
        _ => {}
    })?;
    Ok(result.into_inner())
}

pub(super) fn manage_projects(
    owner: HWND,
    locale: Locale,
    projects: Vec<ProjectProfile>,
    tabs: &[Workspace],
    current: &str,
    panels: &[SavedPanel],
) -> io::Result<Option<Vec<ProjectProfile>>> {
    let mut template =
        DialogTemplate::new(locale.get("MainWindowCommands.ManageProjects"), [464, 238]);
    widgets::label(
        &mut template,
        [10, 9, 444, 29],
        locale.get("ProjectDialogs.SavedCommandsRunOnlyWhenYouChoose"),
    );
    widgets::list(&mut template, LIST, [10, 43, 444, 130], false);
    list_actions(&mut template, locale, 181, "BasicDialogs.Add");
    status_label(&mut template, 207, 259);
    widgets::footer(
        &mut template,
        locale,
        211,
        locale.get("BackgroundWindow.Save"),
    );

    let state = RefCell::new(projects);
    let accepted = std::cell::Cell::new(false);
    widgets::show(owner, template, &|dialog, event| {
        let Some(mut projects) = state.try_borrow_mut().ok() else {
            return;
        };
        let selected = selected_row(dialog);
        match event {
            Event::Init => project_rows(dialog, locale, &projects, tabs, 0),
            Event::Command { id: LIST, code } if u32::from(code) == LBN_SELCHANGE => {
                enable_list_actions(dialog, selected.is_some(), true);
            }
            Event::Command { id, code }
                if matches!(id, ADD | EDIT) || id == LIST && u32::from(code) == LBN_DBLCLK =>
            {
                let index = if id == ADD { None } else { selected };
                let working = if let Some(index) = index {
                    let Some(project) = projects.get(index) else {
                        return;
                    };
                    project.clone()
                } else if id == ADD {
                    let mut project = ProjectProfile::new(current);
                    project.name = locale.get("ProjectModels.NewProject").into();
                    project
                } else {
                    return;
                };
                match edit_project(dialog.hwnd(), locale, working, tabs, current, panels) {
                    Ok(Some(project)) => {
                        let index = match index {
                            Some(index) => {
                                projects[index] = project;
                                index
                            }
                            None => {
                                projects.push(project);
                                projects.len() - 1
                            }
                        };
                        project_rows(dialog, locale, &projects, tabs, index);
                        dialog.set_text(STATUS, "");
                    }
                    Ok(None) => {}
                    Err(error) => dialog.set_text(STATUS, &error.to_string()),
                }
            }
            Event::Command { id: REMOVE, .. } => {
                if let Some(index) = selected.filter(|index| *index < projects.len()) {
                    projects.remove(index);
                    project_rows(dialog, locale, &projects, tabs, index);
                }
            }
            Event::Command { id: OK, .. } => {
                accepted.set(true);
                dialog.done();
            }
            _ => {}
        }
    })?;
    Ok(accepted.get().then(|| state.into_inner()))
}

fn project_rows(
    dialog: Dialog,
    locale: Locale,
    projects: &[ProjectProfile],
    tabs: &[Workspace],
    selected: usize,
) {
    dialog.rows(
        LIST,
        projects.iter().map(|project| {
            let count = locale
                .get("ProjectDialogs.Commands")
                .replace("{0}", &project.commands.len().to_string());
            let tab = tabs
                .iter()
                .find(|tab| tab.id == project.workspace_id)
                .map_or("", |tab| tab.name.as_str());
            format!("{} · {}{}", project.name, count, tab)
        }),
        false,
    );
    select_row(dialog, selected, projects.len());
    enable_list_actions(dialog, !projects.is_empty(), true);
}

fn list_actions(template: &mut DialogTemplate, locale: Locale, y: u16, add: &str) {
    widgets::button(template, ADD, [10, y, 100, 16], locale.get(add));
    widgets::button(
        template,
        EDIT,
        [118, y, 100, 16],
        locale.get("ProjectDialogs.Edit"),
    );
    widgets::button(
        template,
        REMOVE,
        [226, y, 100, 16],
        locale.get("ProjectDialogs.Remove"),
    );
}

fn selected_row(dialog: Dialog) -> Option<usize> {
    dialog.selected(LIST, false).first().copied()
}

fn select_row(dialog: Dialog, index: usize, len: usize) {
    if len != 0 {
        dialog.select(LIST, index.min(len - 1));
    }
}

fn enable_list_actions(dialog: Dialog, selected: bool, allow_add: bool) {
    dialog.enable(EDIT, selected);
    dialog.enable(REMOVE, selected);
    dialog.enable(ADD, allow_add);
}

fn status_label(template: &mut DialogTemplate, y: u16, width: u16) {
    use windows_sys::Win32::System::SystemServices::SS_NOPREFIX;
    template.item(0x82, STATUS, [10, y, width, 27], SS_NOPREFIX, "");
}

fn edit_project(
    owner: HWND,
    locale: Locale,
    working: ProjectProfile,
    tabs: &[Workspace],
    current: &str,
    panels: &[SavedPanel],
) -> io::Result<Option<ProjectProfile>> {
    let mut template = DialogTemplate::new(locale.get("ProjectDialogs.EditProject"), [464, 261]);
    widgets::label(
        &mut template,
        [10, 8, 444, 10],
        locale.get("EditorWindow.Name"),
    );
    widgets::input(&mut template, NAME, [10, 20, 444, 15]);
    widgets::label(
        &mut template,
        [10, 44, 444, 10],
        locale.get("ProjectDialogs.InitialTab"),
    );
    widgets::combo(&mut template, TAB, [10, 56, 444, 120]);
    widgets::check(
        &mut template,
        STARTUP,
        [10, 81, 444, 14],
        locale.get("Recovery.ProjectAtStartup"),
    );
    widgets::list(&mut template, LIST, [10, 100, 444, 94], false);
    list_actions(&mut template, locale, 201, "ProjectDialogs.AddCommand");
    status_label(&mut template, 227, 259);
    widgets::footer(
        &mut template,
        locale,
        235,
        locale.get("BackgroundWindow.Save"),
    );

    let state = RefCell::new(working);
    let accepted = std::cell::Cell::new(false);
    widgets::show(owner, template, &|dialog, event| {
        let Some(mut project) = state.try_borrow_mut().ok() else {
            return;
        };
        let selected = selected_row(dialog);
        match event {
            Event::Init => {
                dialog.edit(NAME, &project.name, 255);
                let tab = tabs
                    .iter()
                    .position(|tab| tab.id == project.workspace_id)
                    .or_else(|| tabs.iter().position(|tab| tab.id == current))
                    .unwrap_or_default();
                dialog.options(TAB, tabs.iter().map(|tab| &tab.name), tab);
                dialog.check(STARTUP, project.restore_on_startup);
                command_rows(dialog, &project.commands, 0);
            }
            Event::Command { id: LIST, code } if u32::from(code) == LBN_SELCHANGE => {
                enable_list_actions(dialog, selected.is_some(), project.commands.len() < 64);
            }
            Event::Command { id, code }
                if matches!(id, ADD | EDIT) || id == LIST && u32::from(code) == LBN_DBLCLK =>
            {
                let index = if id == ADD { None } else { selected };
                let working = if let Some(index) = index {
                    let Some(command) = project.commands.get(index) else {
                        return;
                    };
                    command.clone()
                } else if id == ADD && project.commands.len() < 64 {
                    let mut command = ProjectCommand::new();
                    command.name = locale.get("ProjectModels.Terminal").into();
                    command
                } else {
                    return;
                };
                let sessions = project_sessions(panels, &project.id, &working.id);
                match edit_command(dialog.hwnd(), locale, working, &sessions) {
                    Ok(Some(command)) => {
                        let index = match index {
                            Some(index) => {
                                project.commands[index] = command;
                                index
                            }
                            None => {
                                project.commands.push(command);
                                project.commands.len() - 1
                            }
                        };
                        command_rows(dialog, &project.commands, index);
                        dialog.set_text(STATUS, "");
                    }
                    Ok(None) => {}
                    Err(error) => dialog.set_text(STATUS, &error.to_string()),
                }
            }
            Event::Command { id: REMOVE, .. } => {
                if let Some(index) = selected.filter(|index| *index < project.commands.len()) {
                    project.commands.remove(index);
                    command_rows(dialog, &project.commands, index);
                }
            }
            Event::Command { id: OK, .. } => {
                let name = dialog.text(NAME, 255);
                let Some(tab) = dialog.choice(TAB).and_then(|index| tabs.get(index)) else {
                    return;
                };
                if name.trim().is_empty() {
                    dialog.set_text(STATUS, &required_value(locale, "EditorWindow.Name"));
                    dialog.focus(NAME);
                    return;
                }
                project.name = name.trim().to_owned();
                project.workspace_id.clone_from(&tab.id);
                project.restore_on_startup = dialog.checked(STARTUP);
                accepted.set(true);
                dialog.done();
            }
            _ => {}
        }
    })?;
    Ok(accepted.get().then(|| state.into_inner()))
}

fn command_rows(dialog: Dialog, commands: &[ProjectCommand], selected: usize) {
    dialog.rows(
        LIST,
        commands
            .iter()
            .map(|command| format!("{} · {}", command.name, command.executable)),
        false,
    );
    select_row(dialog, selected, commands.len());
    enable_list_actions(dialog, !commands.is_empty(), commands.len() < 64);
}

fn required_value(locale: Locale, field: &str) -> String {
    locale
        .get("EditorWindow.EnterAValueFor")
        .replace("{0}", locale.get(field))
}

fn project_sessions(panels: &[SavedPanel], project: &str, command: &str) -> Vec<SavedAgentSession> {
    let mut keys = HashSet::new();
    panels
        .iter()
        .filter(|panel| {
            panel.project_id.as_deref() == Some(project)
                && panel.command_id.as_deref() == Some(command)
        })
        .flat_map(|panel| &panel.agent_sessions)
        .filter_map(|value| serde_json::from_value::<SavedAgentSession>(value.clone()).ok())
        .filter(|session| {
            session.provider.conversation_id(&session.id).is_some()
                && windowdock_agent::valid_session_key(&session.key, session.provider)
                && keys.insert(session.key.clone())
        })
        .collect()
}
