use std::{
    cell::{Cell, RefCell},
    io,
};

use windowdock_l10n::Locale;
use windowdock_profile::Workspace;
use windowdock_windows::WindowCandidate;
use windows_sys::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{BN_CLICKED, EN_CHANGE, LBN_DBLCLK, LBN_SELCHANGE},
};

use super::{
    lists::mode_key,
    widgets::{self, Dialog, Event, OK},
};
use crate::desktop::{
    dialogs::DialogTemplate,
    session::{Rule, RuleDecision, evaluate_rules},
    view::terminal_ui::show_readonly_text,
};

const LIST: u16 = 360;
const AUTOMATIC: u16 = 361;
const ADD: u16 = 362;
const EDIT: u16 = 363;
const REMOVE: u16 = 364;
const PREVIEW: u16 = 365;
const TARGET: u16 = 366;
const MODE: u16 = 367;
const ENABLED: u16 = 368;
const EXCLUDE: u16 = 369;
const TERMINAL: u16 = 370;
const OVERFLOW: u16 = 371;
const NAME: u16 = 372;
const PROCESS: u16 = 373;
const TITLE: u16 = 374;
const PATH: u16 = 375;
const FOLDER: u16 = 376;

pub(super) struct RulePreview<'a> {
    pub workspaces: &'a [Workspace],
    pub current: &'a str,
    pub windows: &'a [WindowCandidate],
    pub folders: &'a [Option<String>],
}

pub(super) fn manager(
    owner: HWND,
    locale: Locale,
    initial: Vec<Rule>,
    automatic: bool,
    context: RulePreview<'_>,
) -> io::Result<Option<(Vec<Rule>, bool)>> {
    let mut template = DialogTemplate::new(locale.get("RuleDialogs.CaptureRules"), [464, 248]);
    widgets::check(
        &mut template,
        AUTOMATIC,
        [10, 9, 444, 13],
        locale.get("RuleDialogs.AutomaticallyCaptureMatchingNewWindows"),
    );
    widgets::label(
        &mut template,
        [10, 26, 444, 21],
        locale.get("RuleDialogs.ExclusionsTakePriorityPreviewShowsTheResult"),
    );
    for (index, (id, key)) in [
        (ADD, "BasicDialogs.Add"),
        (EDIT, "ProjectDialogs.Edit"),
        (REMOVE, "ProjectDialogs.Remove"),
        (PREVIEW, "RuleDialogs.Check"),
    ]
    .into_iter()
    .enumerate()
    {
        widgets::button(
            &mut template,
            id,
            [10 + 87 * index as u16, 49, 80, 16],
            locale.get(key),
        );
    }
    widgets::list(&mut template, LIST, [10, 73, 444, 139], false);
    widgets::footer(
        &mut template,
        locale,
        223,
        locale.get("BackgroundWindow.Save"),
    );
    let rules = RefCell::new(initial);
    let saved = Cell::new(None);
    let failure = RefCell::new(None);
    let refresh = |dialog: Dialog, select: usize| {
        let rows: Vec<_> = rules
            .borrow()
            .iter()
            .map(|rule| {
                let prefix = if rule.exclude {
                    locale.get("RuleDialogs.Exclude")
                } else {
                    ""
                };
                let suffix = if rule.enabled {
                    ""
                } else {
                    locale.get("RuleDialogs.Disabled")
                };
                let process = if rule.process.is_empty() {
                    locale.get("RuleDialogs.AnyApplication")
                } else {
                    &rule.process
                };
                let mode = if rule.exclude {
                    ""
                } else {
                    locale.get(mode_key(rule.link))
                };
                [
                    format!("{prefix}{}{suffix}", rule.name),
                    process.to_owned(),
                    rule.title.clone(),
                    mode.to_owned(),
                ]
                .into_iter()
                .filter(|value| !value.is_empty())
                .collect::<Vec<_>>()
                .join(" · ")
            })
            .collect();
        let count = rows.len();
        dialog.rows(LIST, rows, false);
        if count > 0 {
            dialog.select(LIST, select.min(count - 1));
        }
        dialog.enable(EDIT, count > 0);
        dialog.enable(REMOVE, count > 0);
    };
    widgets::show(owner, template, &|dialog, event| match event {
        Event::Init => {
            dialog.check(AUTOMATIC, automatic);
            refresh(dialog, 0);
            dialog.focus(LIST);
        }
        Event::Command { id: OK, .. } => {
            saved.set(Some(dialog.checked(AUTOMATIC)));
            dialog.done();
        }
        Event::Command { id: REMOVE, .. } => {
            if let Some(&index) = dialog.selected(LIST, false).first()
                && index < rules.borrow().len()
            {
                rules.borrow_mut().remove(index);
                refresh(dialog, index);
            }
        }
        Event::Command { id, code }
            if matches!(id, ADD | EDIT) || id == LIST && u32::from(code) == LBN_DBLCLK =>
        {
            let selected = if id == ADD {
                None
            } else {
                dialog.selected(LIST, false).first().copied()
            };
            let rule = if id == ADD {
                Some(Rule::new(
                    context.current,
                    locale.get("WindowRules.NewRule"),
                ))
            } else {
                selected.and_then(|index| rules.borrow().get(index).cloned())
            };
            if let Some(rule) = rule {
                match editor(dialog.hwnd(), locale, rule, context.workspaces) {
                    Ok(Some(rule)) => {
                        let mut working = rules.borrow_mut();
                        let index = if let Some(index) = selected {
                            working[index] = rule;
                            index
                        } else {
                            working.push(rule);
                            working.len() - 1
                        };
                        drop(working);
                        refresh(dialog, index);
                    }
                    Ok(None) => {}
                    Err(error) => {
                        failure.replace(Some(error));
                        dialog.done();
                    }
                }
            }
        }
        Event::Command { id: PREVIEW, .. } => {
            let preview = preview(
                locale,
                &rules.borrow(),
                context.workspaces,
                context.windows,
                context.folders,
            );
            let result = show_readonly_text(
                dialog.hwnd(),
                locale,
                locale.get("RuleDialogs.RulePreview"),
                &preview,
            );
            if let Err(error) = result {
                failure.replace(Some(error));
                dialog.done();
            }
        }
        Event::Command { id: LIST, code } if u32::from(code) == LBN_SELCHANGE => {
            let selected = !dialog.selected(LIST, false).is_empty();
            dialog.enable(EDIT, selected);
            dialog.enable(REMOVE, selected);
        }
        _ => {}
    })?;
    if let Some(error) = failure.into_inner() {
        return Err(error);
    }
    Ok(saved.get().map(|automatic| (rules.into_inner(), automatic)))
}

fn preview(
    locale: Locale,
    rules: &[Rule],
    workspaces: &[Workspace],
    windows: &[WindowCandidate],
    folders: &[Option<String>],
) -> String {
    windows
        .iter()
        .zip(folders)
        .map(|(window, folder)| {
            let decision = match evaluate_rules(rules, window, folder.as_deref()) {
                RuleDecision::Excluded(rule) => {
                    format!("{} · {}", locale.get("RuleDialogs.Excluded"), rule.name)
                }
                RuleDecision::Capture(rule) => {
                    let tab = workspaces
                        .iter()
                        .find(|tab| tab.id == rule.workspace)
                        .map_or_else(
                            || locale.get("RuleDialogs.NotFound"),
                            |tab| tab.name.as_str(),
                        );
                    format!(
                        "{} · {} · {}",
                        rule.name,
                        locale.get(mode_key(rule.link)),
                        tab
                    )
                }
                RuleDecision::None => locale.get("RuleDialogs.NoMatchingRule").to_owned(),
            };
            format!("{} · {} · {decision}", window.title, window.process_name)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn editor(
    owner: HWND,
    locale: Locale,
    rule: Rule,
    workspaces: &[Workspace],
) -> io::Result<Option<Rule>> {
    let mut template = DialogTemplate::new(locale.get("RuleDialogs.CaptureRule"), [464, 287]);
    let fields = [
        (NAME, "EditorWindow.Name", rule.name.as_str(), 80),
        (PROCESS, "RuleDialogs.Application", &rule.process, 256),
        (TITLE, "RuleDialogs.WindowTitle", &rule.title, 512),
        (PATH, "WindowSearch.Executable", &rule.executable, 2048),
        (FOLDER, "EditorWindow.ProjectFolder", &rule.directory, 2048),
    ];
    for (index, (id, name, _, _)) in fields.iter().enumerate() {
        let y = 10 + index as u16 * 21;
        widgets::label(&mut template, [10, y + 2, 130, 13], locale.get(name));
        widgets::input(&mut template, *id, [145, y, 309, 15]);
    }
    widgets::label(&mut template, [10, 118, 130, 13], locale.get("Models.Tab"));
    widgets::combo(&mut template, TARGET, [145, 115, 309, 100]);
    widgets::label(
        &mut template,
        [10, 141, 130, 13],
        locale.get("ForegroundCapture.Mode"),
    );
    widgets::combo(&mut template, MODE, [145, 138, 309, 50]);
    for (index, (id, key)) in [
        (ENABLED, "RuleDialogs.RuleEnabled"),
        (EXCLUDE, "RuleDialogs.ExcludeMatchingWindowsFromCapture"),
        (TERMINAL, "RuleDialogs.TerminalsOnly"),
        (OVERFLOW, "RuleDialogs.CreateTabsWhenFull"),
    ]
    .into_iter()
    .enumerate()
    {
        widgets::check(
            &mut template,
            id,
            [10, 163 + index as u16 * 15, 444, 12],
            locale.get(key),
        );
    }
    widgets::label(
        &mut template,
        [10, 226, 444, 26],
        locale.get("RuleDialogs.PatternsMatchesAnyTextMatchesOneCharacter"),
    );
    widgets::footer(
        &mut template,
        locale,
        260,
        locale.get("BackgroundWindow.Save"),
    );
    let selected = workspaces
        .iter()
        .position(|tab| tab.id == rule.workspace)
        .unwrap_or_default();
    let answer = RefCell::new(None);
    let update = |dialog: Dialog| {
        let route = !dialog.checked(EXCLUDE);
        for id in [TARGET, MODE, OVERFLOW] {
            dialog.enable(id, route);
        }
        dialog.enable(OK, !dialog.text(NAME, 80).trim().is_empty());
    };
    widgets::show(owner, template, &|dialog, event| match event {
        Event::Init => {
            for (id, _, value, limit) in fields {
                dialog.edit(id, value, limit);
            }
            dialog.options(TARGET, workspaces.iter().map(|tab| &tab.name), selected);
            dialog.options(
                MODE,
                [locale.get(mode_key(false)), locale.get(mode_key(true))],
                usize::from(rule.link),
            );
            for (id, set) in [
                (ENABLED, rule.enabled),
                (EXCLUDE, rule.exclude),
                (TERMINAL, rule.terminal_only),
                (OVERFLOW, rule.overflow),
            ] {
                dialog.check(id, set);
            }
            update(dialog);
            dialog.focus(NAME);
        }
        Event::Command { id: NAME, code } if u32::from(code) == EN_CHANGE => update(dialog),
        Event::Command { id: EXCLUDE, code } if u32::from(code) == BN_CLICKED => update(dialog),
        Event::Command { id: OK, .. } => {
            let mut rule = rule.clone();
            rule.name = dialog.text(NAME, 80).trim().to_owned();
            if rule.name.is_empty() {
                return;
            }
            rule.process = dialog.text(PROCESS, 256).trim().to_owned();
            rule.title = dialog.text(TITLE, 512).trim().to_owned();
            rule.executable = dialog.text(PATH, 2048).trim().to_owned();
            rule.directory = dialog.text(FOLDER, 2048).trim().to_owned();
            if let Some(tab) = dialog
                .choice(TARGET)
                .and_then(|index| workspaces.get(index))
            {
                rule.workspace.clone_from(&tab.id);
            }
            if rule.id.is_empty() {
                rule.id = windowdock_profile::new_id();
            }
            rule.enabled = dialog.checked(ENABLED);
            rule.exclude = dialog.checked(EXCLUDE);
            rule.terminal_only = dialog.checked(TERMINAL);
            rule.overflow = dialog.checked(OVERFLOW);
            rule.link = dialog.choice(MODE) == Some(1);
            answer.replace(Some(rule));
            dialog.done();
        }
        _ => {}
    })?;
    Ok(answer.into_inner())
}

pub(super) fn foreground(
    owner: HWND,
    locale: Locale,
    window: &WindowCandidate,
    tabs: &[String],
    selected: usize,
    link: bool,
) -> io::Result<Option<(usize, bool)>> {
    let mut template = DialogTemplate::new(locale.get("ForegroundCapture.Title"), [464, 144]);
    widgets::label(
        &mut template,
        [10, 10, 444, 30],
        &format!("{} · {}", window.title, window.process_name),
    );
    widgets::label(&mut template, [10, 49, 132, 13], locale.get("Models.Tab"));
    widgets::combo(&mut template, TARGET, [145, 45, 309, 150]);
    widgets::label(
        &mut template,
        [10, 77, 132, 13],
        locale.get("ForegroundCapture.Mode"),
    );
    widgets::combo(&mut template, MODE, [145, 73, 309, 58]);
    widgets::footer(
        &mut template,
        locale,
        115,
        locale.get("ForegroundCapture.Add"),
    );
    let result = Cell::new(None);
    widgets::show(owner, template, &|dialog, event| match event {
        Event::Init => {
            dialog.options(TARGET, tabs, selected);
            dialog.options(
                MODE,
                [locale.get(mode_key(false)), locale.get(mode_key(true))],
                usize::from(link),
            );
            dialog.focus(TARGET);
        }
        Event::Command { id: OK, .. } => {
            if let Some(target) = dialog.choice(TARGET).filter(|target| *target < tabs.len()) {
                result.set(Some((target, dialog.choice(MODE) == Some(1))));
                dialog.done();
            }
        }
        _ => {}
    })?;
    Ok(result.get())
}
