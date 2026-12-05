use std::{
    cell::{Cell, RefCell},
    io,
    path::Path,
};

use windowdock_agent::SavedAgentSession;
use windowdock_l10n::Locale;
use windowdock_profile::{SavedPanel, now_utc_ticks};
use windowdock_projects::{ProjectProfile, RecoveryShortcut, ResumeChoice, read_projects};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{LBN_DBLCLK, LBN_SELCHANGE},
};

use super::{Desktop, JobKey, new_shortcut, project_command, recovery_conversations};
use crate::desktop::{
    dialogs::{DialogTemplate, pick_local_file},
    view::dialog_widgets::{self as widgets, Dialog, Event, OK},
};

const ROWS: u16 = 300;
const ALL: u16 = 301;
const RETRY: u16 = 302;
const BIND: u16 = 303;
const SHORTCUT: u16 = 304;
const FORGET: u16 = 305;
const HISTORY: u16 = 306;
const CHOOSE: u16 = 307;
const NEW: u16 = 308;
const DETAIL: u16 = 309;
const STATUS: u16 = 310;
const LINK_EXTERNALLY: u16 = 311;

#[derive(Clone, PartialEq, Eq)]
struct Row {
    id: String,
    label: String,
    status: String,
}

pub(super) fn show_recovery(desktop: &mut Desktop, initial: Option<&str>) -> io::Result<bool> {
    let locale = desktop.locale;
    let owner = desktop.window;
    let mut template = DialogTemplate::new(locale.get("RecoveryReport.Title"), [464, 295]);
    widgets::label(
        &mut template,
        [10, 8, 444, 26],
        locale.get("Recovery.RestorePendingHelp"),
    );
    widgets::list(&mut template, ROWS, [10, 37, 444, 131], false);
    text_area(&mut template, DETAIL, [10, 175, 444, 27]);
    text_area(&mut template, STATUS, [10, 260, 355, 27]);
    for (id, x, y, width, key) in [
        (ALL, 10, 204, 139, "RecoveryReport.RestoreAll"),
        (RETRY, 158, 204, 146, "RecoveryReport.Retry"),
        (BIND, 313, 204, 141, "Recovery.ChooseOpenWindow"),
        (SHORTCUT, 10, 222, 139, "RecoveryReport.EditShortcut"),
        (HISTORY, 158, 222, 146, "Recovery.TerminalHistory"),
        (FORGET, 313, 222, 141, "SessionDialogs.Forget"),
        (CHOOSE, 10, 240, 216, "RecoveryReport.ChooseConversation"),
        (NEW, 236, 240, 218, "RecoveryReport.StartNewConversation"),
        (OK, 374, 272, 80, "BasicDialogs.Close"),
    ] {
        widgets::button(&mut template, id, [x, y, width, 15], locale.get(key));
    }

    let refreshed = Cell::new(false);
    let state = RefCell::new((desktop, Vec::<Row>::new()));
    widgets::show(owner, template, &|dialog, event| {
        let Ok(mut state) = state.try_borrow_mut() else {
            return;
        };
        let (desktop, current) = &mut *state;
        if matches!(event, Event::Init) {
            dialog.tick(300);
        }
        let selected = if matches!(event, Event::Init) {
            initial.map(str::to_owned)
        } else {
            selected_row(dialog, current).map(|row| row.id.clone())
        };
        match event {
            Event::Tick => {
                if desktop.session.prune_closed() {
                    if let Some(agents) = &mut desktop.agents {
                        agents.prune_closed(&desktop.session);
                    }
                    refreshed.set(true);
                }
                desktop.update_agent_events();
                desktop.poll_projects();
            }
            Event::Command { id: OK, .. } => {
                dialog.done();
                return;
            }
            Event::Command {
                id: LIST_CHANGED,
                code,
            } if u32::from(code) == LBN_SELCHANGE => {}
            Event::Command { id, .. }
                if matches!(
                    id,
                    ALL | RETRY | BIND | SHORTCUT | FORGET | HISTORY | CHOOSE | NEW
                ) =>
            {
                dialog.set_text(STATUS, "");
                match act(desktop, dialog, id, selected.as_deref()) {
                    Ok(changed) => {
                        refreshed.set(refreshed.get() || changed);
                        if id == HISTORY && selected.is_some() {
                            dialog.done();
                            return;
                        }
                    }
                    Err(error) => dialog.set_text(STATUS, &error.to_string()),
                }
            }
            _ => {}
        }
        let projects = match read_projects(&desktop.session.profile) {
            Ok(projects) => projects,
            Err(error) => {
                dialog.set_text(STATUS, &error.to_string());
                Vec::new()
            }
        };
        refresh(desktop, dialog, current, &projects, selected.as_deref());
    })?;
    Ok(refreshed.get())
}

const LIST_CHANGED: u16 = ROWS;

fn text_area(template: &mut DialogTemplate, id: u16, rect: [u16; 4]) {
    use windows_sys::Win32::System::SystemServices::SS_NOPREFIX;
    template.item(0x82, id, rect, SS_NOPREFIX, "");
}

fn selected_row(dialog: Dialog, rows: &[Row]) -> Option<&Row> {
    dialog
        .selected(ROWS, false)
        .first()
        .and_then(|index| rows.get(*index))
}

fn refresh(
    desktop: &Desktop,
    dialog: Dialog,
    current: &mut Vec<Row>,
    projects: &[ProjectProfile],
    selected: Option<&str>,
) {
    let locale = desktop.locale;
    let profile = &desktop.session.profile;
    let pending = profile.restorable_panels(now_utc_ticks());
    let rows = pending
        .filter_map(|panel| {
            let live = desktop.session.live.contains_key(&panel.id);
            if live && !desktop.projects.reports.contains_key(&panel.id) {
                return None;
            }
            let shortcut = JobKey::Shortcut(panel.id.clone());
            let project = project_command(projects, panel);
            let status = desktop
                .projects
                .attempts
                .get(&shortcut)
                .map(|attempt| attempt.describe(locale, true))
                .or_else(|| {
                    project.and_then(|(project, command)| {
                        desktop
                            .projects
                            .attempts
                            .get(&super::command_key(project, &command.id))
                            .map(|attempt| attempt.describe(locale, false))
                    })
                })
                .or_else(|| {
                    desktop
                        .projects
                        .reports
                        .get(&panel.id)
                        .map(|report| report.describe(locale))
                })
                .unwrap_or_else(|| locale.get("RecoveryReport.Unchecked").to_owned());
            let tab = profile
                .settings
                .workspace(&panel.workspace_id)
                .map_or("", |tab| tab.name.as_str());
            let name = super::super::panel_name(panel);
            Some(Row {
                id: panel.id.clone(),
                label: format!("{name} · {tab} · {status}"),
                status,
            })
        })
        .collect::<Vec<_>>();
    if &rows != current {
        dialog.rows(ROWS, rows.iter().map(|row| &row.label), false);
        if let Some(index) = rows
            .iter()
            .position(|row| Some(row.id.as_str()) == selected)
        {
            dialog.select(ROWS, index);
        }
        *current = rows;
    }
    let row = selected_row(dialog, current);
    let panel = row.and_then(|row| {
        profile
            .groups
            .panels
            .iter()
            .find(|panel| panel.id == row.id)
    });
    let can_act = panel.is_some_and(|panel| !desktop.recovering_role(panel));
    let is_pending = panel.is_some_and(|panel| !desktop.session.live.contains_key(&panel.id));
    let project = panel.and_then(|panel| project_command(projects, panel));
    let conversation = can_act
        && project.is_some()
        && desktop.session.profile.settings.remember_agent_sessions
        && row.is_some_and(|row| {
            is_pending
                || desktop.projects.reports.get(&row.id).is_some_and(|report| {
                    matches!(
                        report.key,
                        "RecoveryReport.ResumeMismatch"
                            | "RecoveryReport.ResumeUnconfirmed"
                            | "RecoveryReport.ResumeSelectionNeeded"
                    )
                })
        });
    dialog.enable(
        ALL,
        profile.restorable_panels(now_utc_ticks()).any(|panel| {
            !desktop.session.live.contains_key(&panel.id) && !desktop.recovering_role(panel)
        }),
    );
    dialog.enable(RETRY, can_act && is_pending);
    dialog.enable(BIND, can_act && is_pending);
    dialog.enable(SHORTCUT, can_act && is_pending && project.is_none());
    dialog.enable(FORGET, can_act && is_pending);
    dialog.enable(
        HISTORY,
        panel.is_some_and(|panel| desktop.saved_terminal_history_exists(&panel.id)),
    );
    dialog.enable(
        CHOOSE,
        conversation && panel.is_some_and(|panel| !panel.agent_sessions.is_empty()),
    );
    dialog.enable(NEW, conversation);
    dialog.set_text(
        DETAIL,
        row.map_or(locale.get("RecoveryReport.Empty"), |row| {
            row.status.as_str()
        }),
    );
}

fn act(desktop: &mut Desktop, dialog: Dialog, id: u16, selected: Option<&str>) -> io::Result<bool> {
    if id == ALL {
        return desktop.restore_saved(None);
    }
    let Some(selected) = selected else {
        return Ok(false);
    };
    let panel = desktop.saved_role(selected)?;
    if id == HISTORY {
        desktop.open_saved_terminal_history(&panel.id)?;
        return Ok(false);
    }
    if desktop.recovering_role(&panel) {
        return Ok(false);
    }
    match id {
        RETRY => desktop.restore_saved(Some(selected)),
        BIND => bind(desktop, dialog.hwnd(), &panel),
        SHORTCUT => desktop.edit_recovery_shortcut(dialog.hwnd(), &panel),
        FORGET => {
            let frame = desktop
                .session
                .checkpoint(desktop.locale.get("SessionDialogs.Forget"));
            desktop.session.release(&panel.id)?;
            desktop.projects.reports.remove(&panel.id);
            desktop.projects.resumes.remove(&panel.id);
            desktop.session.record(frame);
            Ok(true)
        }
        CHOOSE | NEW => {
            let projects = read_projects(&desktop.session.profile).map_err(io::Error::other)?;
            let Some((project, command)) = project_command(&projects, &panel) else {
                return Ok(false);
            };
            let sessions = if id == CHOOSE {
                recovery_conversations(&panel, Some(command))
            } else {
                Vec::new()
            };
            if let Some(choice) =
                choose_conversation(dialog.hwnd(), desktop.locale, &sessions, id == NEW)?
            {
                desktop.launch_saved_role(project, command, &panel, choice, true)?;
            }
            Ok(false)
        }
        _ => Ok(false),
    }
}

fn bind(desktop: &mut Desktop, owner: HWND, saved: &SavedPanel) -> io::Result<bool> {
    let locale = desktop.locale;
    let candidates = desktop.session.catalog_including_minimized(true)?;
    let docked = desktop
        .session
        .live_panels()
        .filter(|panel| {
            panel.project_id.is_none()
                || panel.project_id == saved.project_id && panel.command_id == saved.command_id
        })
        .cloned()
        .collect::<Vec<_>>();
    let selections = docked
        .iter()
        .map(|panel| {
            let tab = desktop
                .session
                .profile
                .settings
                .workspace(&panel.workspace_id)
                .map_or("", |tab| tab.name.as_str());
            format!(
                "{} · {tab} · {}",
                super::super::panel_name(panel),
                panel.process_name
            )
        })
        .chain(
            candidates
                .iter()
                .map(|window| format!("{} · {}", window.title, window.process_name)),
        )
        .collect::<Vec<_>>();
    let Some((index, linked)) = choose_row(
        owner,
        locale,
        "Recovery.ChooseOpenWindow",
        "SessionDialogs.AmbiguousSessionsAreNotLinkedAutomatically",
        "SessionDialogs.Link",
        &selections,
        Some((docked.len(), saved.linked)),
    )?
    else {
        return Ok(false);
    };
    let frame = desktop
        .session
        .checkpoint(locale.get("Recovery.ChooseOpenWindow"));
    if let Some(panel) = docked.get(index) {
        desktop.bind_docked_role(saved, &panel.id, "RecoveryReport.ManualAttached")?;
    } else if let Some(candidate) = candidates.get(index - docked.len()) {
        desktop
            .session
            .attach_saved_in_mode(&saved.id, candidate, linked)?;
        let projects = read_projects(&desktop.session.profile).map_err(io::Error::other)?;
        desktop.observe_reattached(
            saved,
            project_command(&projects, saved).map(|(_, command)| command),
            "RecoveryReport.ManualAttached",
        );
    } else {
        return Ok(false);
    }
    desktop.session.select(&saved.workspace_id);
    desktop.session.record(frame);
    desktop
        .projects
        .attempts
        .remove(&JobKey::Shortcut(saved.id.clone()));
    Ok(true)
}

fn choose_row(
    owner: HWND,
    locale: Locale,
    title: &str,
    help: &str,
    approve: &str,
    rows: &[String],
    link_option: Option<(usize, bool)>,
) -> io::Result<Option<(usize, bool)>> {
    let footer = if link_option.is_some() { 201 } else { 181 };
    let mut template = DialogTemplate::new(locale.get(title), [464, footer + 24]);
    widgets::label(&mut template, [10, 8, 444, 26], locale.get(help));
    widgets::list(&mut template, ROWS, [10, 38, 444, 136], false);
    if rows.is_empty() {
        widgets::label(
            &mut template,
            [16, 45, 431, 25],
            locale.get("BasicDialogs.NoMatches"),
        );
    }
    if link_option.is_some() {
        widgets::check(
            &mut template,
            LINK_EXTERNALLY,
            [10, 178, 444, 16],
            locale.get("Compatibility.LinkWindow"),
        );
    }
    widgets::footer(&mut template, locale, footer, locale.get(approve));
    let update_link_option = |dialog: Dialog| {
        if let Some((first_unattached, _)) = link_option {
            let available = dialog
                .selected(ROWS, false)
                .first()
                .is_some_and(|&index| index >= first_unattached && index < rows.len());
            dialog.enable(LINK_EXTERNALLY, available);
        }
    };
    let result = Cell::new(None);
    widgets::show(owner, template, &|dialog, event| match event {
        Event::Init => {
            dialog.rows(ROWS, rows, false);
            dialog.enable(OK, !rows.is_empty());
            if let Some((_, linked)) = link_option {
                dialog.check(LINK_EXTERNALLY, linked);
                update_link_option(dialog);
            }
        }
        Event::Command { id: ROWS, code } if u32::from(code) == LBN_SELCHANGE => {
            update_link_option(dialog);
        }
        Event::Command { id, code } if id == OK || id == ROWS && u32::from(code) == LBN_DBLCLK => {
            if let Some(index) = dialog
                .selected(ROWS, false)
                .first()
                .copied()
                .filter(|index| *index < rows.len())
            {
                let linked = link_option.is_some_and(|(first_unattached, _)| {
                    index >= first_unattached && dialog.checked(LINK_EXTERNALLY)
                });
                result.set(Some((index, linked)));
                dialog.done();
            }
        }
        _ => {}
    })?;
    Ok(result.into_inner())
}

fn choose_conversation(
    owner: HWND,
    locale: Locale,
    sessions: &[SavedAgentSession],
    fresh: bool,
) -> io::Result<Option<ResumeChoice>> {
    if fresh {
        let mut template =
            DialogTemplate::new(locale.get("RecoveryReport.StartNewConversation"), [464, 76]);
        widgets::label(
            &mut template,
            [10, 10, 444, 32],
            locale.get("RecoveryReport.StartNewHelp"),
        );
        widgets::footer(&mut template, locale, 50, locale.get("Workflow.Open"));
        let confirmed = Cell::new(false);
        widgets::show(owner, template, &|dialog, event| {
            if matches!(event, Event::Command { id: OK, .. }) {
                confirmed.set(true);
                dialog.done();
            }
        })?;
        return Ok(confirmed.get().then_some(ResumeChoice::Fresh));
    }
    let rows = sessions
        .iter()
        .map(|session| {
            format!(
                "{} · {} · {}",
                session.provider.name(),
                session.id,
                session.directory
            )
        })
        .collect::<Vec<_>>();
    let choice = choose_row(
        owner,
        locale,
        "RecoveryReport.ChooseConversation",
        "RecoveryReport.ChooseConversationHelp",
        "Workflow.Open",
        &rows,
        None,
    )?;
    Ok(choice
        .and_then(|(index, _)| sessions.get(index))
        .map(|session| ResumeChoice::SavedSession(session.key.clone())))
}

const PATH: u16 = 320;
const TITLE: u16 = 321;
const STARTUP: u16 = 322;
const BROWSE: u16 = 323;

pub(super) fn edit_shortcut(
    owner: HWND,
    locale: Locale,
    role: &SavedPanel,
    existing: Option<&RecoveryShortcut>,
) -> io::Result<Option<Option<RecoveryShortcut>>> {
    let help = locale
        .get("Recovery.ShortcutHelp")
        .replace("{0}", super::super::panel_name(role));
    let mut template = DialogTemplate::new(locale.get("Recovery.Shortcut"), [464, 155]);
    widgets::label(&mut template, [10, 8, 444, 33], &help);
    widgets::input(&mut template, PATH, [10, 41, 372, 15]);
    widgets::button(
        &mut template,
        BROWSE,
        [388, 41, 66, 15],
        locale.get("BackgroundWindow.Browse"),
    );
    widgets::label(
        &mut template,
        [10, 62, 444, 10],
        locale.get("Recovery.ShortcutLaunchTitle"),
    );
    widgets::input(&mut template, TITLE, [10, 73, 444, 15]);
    widgets::label(
        &mut template,
        [10, 92, 444, 18],
        locale.get("Recovery.ShortcutTitleHelp"),
    );
    widgets::check(
        &mut template,
        STARTUP,
        [10, 112, 444, 14],
        locale.get("MainWindowCommands.RestoreOnStartup"),
    );
    text_area(&mut template, STATUS, [10, 128, 267, 24]);
    widgets::footer(
        &mut template,
        locale,
        131,
        locale.get("BackgroundWindow.Save"),
    );
    let result = RefCell::new(None);
    widgets::show(owner, template, &|dialog, event| match event {
        Event::Init => {
            dialog.edit(
                PATH,
                existing.map_or("", |shortcut| shortcut.path.as_str()),
                4096,
            );
            dialog.edit(
                TITLE,
                existing
                    .and_then(|shortcut| shortcut.launch_title.as_deref())
                    .unwrap_or_default(),
                4096,
            );
            dialog.check(
                STARTUP,
                existing.is_none_or(|shortcut| shortcut.reopen_on_startup),
            );
        }
        Event::Command { id: BROWSE, .. } => match pick_local_file(
            dialog.hwnd(),
            locale.get("Recovery.Shortcut"),
            "*.lnk",
            "*.lnk",
            None,
        ) {
            Ok(Some(path)) => dialog.set_text(PATH, &path.to_string_lossy()),
            Ok(None) => {}
            Err(error) => dialog.set_text(STATUS, &error.to_string()),
        },
        Event::Command { id: OK, .. } => {
            let path = dialog.text(PATH, 4096).trim().to_owned();
            if path.is_empty() {
                result.replace(Some(None));
                dialog.done();
                return;
            }
            let mut shortcut = existing.cloned().unwrap_or_else(|| new_shortcut(role));
            shortcut.path = path;
            if !shortcut.valid() || !Path::new(&shortcut.path).is_file() {
                dialog.set_text(STATUS, locale.get("Recovery.ShortcutUnavailable"));
                dialog.focus(PATH);
                return;
            }
            let title = dialog.text(TITLE, 4096).trim().to_owned();
            shortcut.launch_title = (!title.is_empty()).then_some(title);
            shortcut.reopen_on_startup = dialog.checked(STARTUP);
            result.replace(Some(Some(shortcut)));
            dialog.done();
        }
        _ => {}
    })?;
    Ok(result.into_inner())
}
