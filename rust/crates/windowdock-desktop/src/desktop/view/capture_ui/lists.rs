use std::{cell::RefCell, collections::BTreeMap, io};

use windowdock_agent::AgentSignal;
use windowdock_l10n::Locale;
use windowdock_windows::WindowCandidate;
use windows_sys::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{BN_CLICKED, CBN_SELCHANGE, EN_CHANGE, LBN_DBLCLK, LBN_SELCHANGE},
};

use super::widgets::{self, Dialog, Event, OK};
use crate::desktop::{
    dialogs::DialogTemplate,
    session::{CaptureOptions, CaptureResult, CaptureState, Session, matches_query},
    view::task_ui::git_index::{GitIndex, normalize},
};

const QUERY: u16 = 330;
const RESULTS: u16 = 331;
const LINK: u16 = 332;
const TERMINALS: u16 = 333;
const MINIMIZED: u16 = 334;
const USE_RULES: u16 = 335;
const WORKTREE: u16 = 336;

pub(super) struct SearchRow {
    pub title: String,
    pub detail: String,
    pub searchable: String,
    pub desktop: bool,
    pub directory: Option<String>,
}

pub(super) fn pick(
    owner: HWND,
    locale: Locale,
    rows: &[SearchRow],
    capacity: Option<usize>,
    git: Option<&RefCell<GitIndex>>,
) -> io::Result<Option<(Vec<usize>, bool)>> {
    let adding = capacity.is_some();
    let mut template = DialogTemplate::new(
        locale.get(if adding {
            "BasicDialogs.AddOpenWindows"
        } else {
            "BasicDialogs.FindWindow"
        }),
        [464, 252],
    );
    let search_note = locale.get(if adding {
        "BasicDialogs.WindowOrApplicationName"
    } else {
        "BasicDialogs.PanelApplicationOrTab"
    });
    widgets::label(&mut template, [10, 8, 444, 12], search_note);
    widgets::input(&mut template, QUERY, [10, 22, 444, 15]);
    if git.is_some() {
        widgets::label(
            &mut template,
            [10, 46, 126, 14],
            locale.get("Git.FilterWorktree"),
        );
        widgets::combo(&mut template, WORKTREE, [141, 43, 313, 122]);
        widgets::list(&mut template, RESULTS, [10, 69, 444, 123], adding);
    } else {
        widgets::list(&mut template, RESULTS, [10, 44, 444, 148], adding);
    }
    widgets::check(
        &mut template,
        LINK,
        [10, 199, 444, 11],
        locale.get("Compatibility.LinkWindow"),
    );
    if let Some(capacity) = capacity {
        let label = locale
            .get("BasicDialogs.FreeSlotsInThisTabUseCtrl")
            .replace("{0}", &capacity.to_string());
        widgets::label(&mut template, [10, 216, 270, 24], &label);
    }
    widgets::footer(
        &mut template,
        locale,
        228,
        locale.get(if adding {
            "BasicDialogs.Add"
        } else {
            "BasicDialogs.GoTo"
        }),
    );
    let indices: RefCell<Vec<usize>> = RefCell::new(Vec::new());
    let paths = RefCell::new(Vec::<String>::new());
    let answer = RefCell::new(None);
    let selected = |dialog: Dialog| {
        let list = indices.borrow();
        dialog
            .selected(RESULTS, adding)
            .into_iter()
            .filter_map(|index| list.get(index).copied())
            .collect::<Vec<_>>()
    };
    let allowed = |selection: &[usize]| {
        !selection.is_empty() && capacity.is_none_or(|capacity| selection.len() <= capacity)
    };
    let refresh = |dialog: Dialog| {
        let selection = selected(dialog);
        dialog.enable(OK, allowed(&selection));
        dialog.enable(
            LINK,
            adding || selection.first().is_some_and(|&index| rows[index].desktop),
        );
    };
    let filter = |dialog: Dialog| {
        let query = dialog.text(QUERY, 1024);
        let prior = selected(dialog).first().copied();
        let selected_path = dialog.choice(WORKTREE).and_then(|index| {
            index
                .checked_sub(1)
                .and_then(|index| paths.borrow().get(index).cloned())
        });
        let git = git.map(RefCell::borrow);
        let detail = |row: &SearchRow| git.as_ref()?.lookup(row.directory.as_deref()?);
        let mut visible: Vec<_> = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                let checkout = detail(row);
                if selected_path.as_ref().is_some_and(|path| {
                    checkout.is_none_or(|checkout| normalize(&checkout.root) != *path)
                }) {
                    return false;
                }
                if let Some(checkout) = checkout {
                    matches_query(&format!("{} {}", row.searchable, checkout.detail), &query)
                } else {
                    matches_query(&row.searchable, &query)
                }
            })
            .map(|(index, _)| index)
            .collect();
        let query = query.trim().to_lowercase();
        if !query.is_empty() && !adding {
            visible.sort_by_key(|&index| {
                (
                    rows[index].desktop,
                    rows[index].title.to_lowercase() != query,
                )
            });
        }
        let labels = visible
            .iter()
            .map(|&index| {
                let row = &rows[index];
                let mut text = format!("{} · {}", row.title, row.detail);
                if let Some(checkout) = detail(row) {
                    text.push_str(" · ");
                    text.push_str(&checkout.detail);
                }
                text
            })
            .collect::<Vec<_>>();
        let reselect = prior.and_then(|prior| visible.iter().position(|&index| index == prior));
        drop(git);
        indices.replace(visible);
        dialog.rows(RESULTS, labels, adding);
        if !adding && let Some(index) = reselect {
            dialog.select(RESULTS, index);
        }
        refresh(dialog);
    };
    let update_worktrees = |dialog: Dialog| {
        let Some(git) = git else { return };
        let prior = dialog.choice(WORKTREE).and_then(|index| {
            index
                .checked_sub(1)
                .and_then(|index| paths.borrow().get(index).cloned())
        });
        let entries: BTreeMap<_, _> = {
            let git = git.borrow();
            rows.iter()
                .filter_map(|row| {
                    let checkout = git.lookup(row.directory.as_deref()?)?;
                    Some((
                        normalize(&checkout.root),
                        format!("{} · {}", checkout.detail, checkout.root.display()),
                    ))
                })
                .collect()
        };
        let selected = prior
            .and_then(|prior| entries.keys().position(|key| key == &prior))
            .map_or(0, |index| index + 1);
        paths.replace(entries.keys().cloned().collect());
        dialog.options(
            WORKTREE,
            [locale.get("Git.AllWorktrees")]
                .into_iter()
                .chain(entries.values().map(String::as_str)),
            selected,
        );
        dialog.enable(WORKTREE, !entries.is_empty());
    };
    let request_worktrees = || {
        if let Some(git) = git {
            let mut git = git.borrow_mut();
            for directory in rows
                .iter()
                .filter_map(|row| row.directory.as_deref())
                .take(96)
            {
                git.request(None, directory);
            }
        }
    };
    widgets::show(owner, template, &|dialog, event| match event {
        Event::Init => {
            dialog.edit(QUERY, "", 1024);
            update_worktrees(dialog);
            filter(dialog);
            if git.is_some() {
                request_worktrees();
                dialog.tick(65);
            }
            dialog.focus(QUERY);
        }
        Event::Tick => {
            if git.is_some_and(|git| git.borrow_mut().poll()) {
                update_worktrees(dialog);
                filter(dialog);
            }
            request_worktrees();
        }
        Event::Command { id: WORKTREE, code } if u32::from(code) == CBN_SELCHANGE => filter(dialog),
        Event::Command { id: QUERY, code } if u32::from(code) == EN_CHANGE => filter(dialog),
        Event::Command { id: RESULTS, code } if u32::from(code) == LBN_SELCHANGE => refresh(dialog),
        Event::Command { id, code }
            if id == OK || id == RESULTS && u32::from(code) == LBN_DBLCLK =>
        {
            let selection = selected(dialog);
            if allowed(&selection) {
                let linked = rows[selection[0]].desktop && dialog.checked(LINK);
                answer.replace(Some((selection, linked)));
                dialog.done();
            }
        }
        _ => {}
    })?;
    Ok(answer.into_inner())
}

pub(super) fn collection_options(
    owner: HWND,
    locale: Locale,
    session: &Session,
    windows: &[WindowCandidate],
    signals: &[AgentSignal],
) -> io::Result<Option<CaptureOptions>> {
    let mut template = DialogTemplate::new(locale.get("Workflow.CollectOptions"), [464, 282]);
    widgets::label(
        &mut template,
        [10, 8, 444, 26],
        &locale
            .get("Workflow.CaptureDestination")
            .replace("{0}", &session.profile.settings.current().name),
    );
    widgets::label(
        &mut template,
        [10, 37, 444, 12],
        locale.get("BasicDialogs.WindowOrApplicationName"),
    );
    widgets::input(&mut template, QUERY, [10, 52, 444, 15]);
    for (index, (id, key)) in [
        (TERMINALS, "RuleDialogs.TerminalsOnly"),
        (MINIMIZED, "Workflow.IncludeMinimized"),
        (USE_RULES, "Workflow.UseRules"),
    ]
    .into_iter()
    .enumerate()
    {
        widgets::check(
            &mut template,
            id,
            [10, 72 + 14 * index as u16, 444, 12],
            locale.get(key),
        );
    }
    widgets::list(&mut template, RESULTS, [10, 118, 444, 126], false);
    widgets::footer(
        &mut template,
        locale,
        255,
        locale.get("MainWindow.CollectWindows"),
    );
    let answer = RefCell::new(None);
    let options = |dialog: Dialog| CaptureOptions {
        terminals: dialog.checked(TERMINALS),
        minimized: dialog.checked(MINIMIZED),
        rules: dialog.checked(USE_RULES),
        query: dialog.text(QUERY, 1024),
    };
    let refresh = |dialog: Dialog| {
        let results = session.preview_collection(windows, &options(dialog), signals);
        dialog.enable(
            OK,
            results
                .iter()
                .any(|result| result.state == CaptureState::Ready),
        );
        dialog.rows(
            RESULTS,
            results.iter().map(|result| capture_label(locale, result)),
            false,
        );
    };
    widgets::show(owner, template, &|dialog, event| match event {
        Event::Init => {
            dialog.check(USE_RULES, true);
            dialog.edit(QUERY, "", 1024);
            refresh(dialog);
            dialog.focus(QUERY);
        }
        Event::Command { id: OK, .. } => {
            answer.replace(Some(options(dialog)));
            dialog.done();
        }
        Event::Command { id: QUERY, code } if u32::from(code) == EN_CHANGE => refresh(dialog),
        Event::Command {
            id: TERMINALS | MINIMIZED | USE_RULES,
            code,
        } if u32::from(code) == BN_CLICKED => refresh(dialog),
        _ => {}
    })?;
    Ok(answer.into_inner())
}

pub(super) fn capture_label(locale: Locale, result: &CaptureResult) -> String {
    let mut fields = vec![
        result.window.title.as_str(),
        &result.window.process_name,
        locale.get(result.state.key()),
    ];
    if let Some(tab) = &result.tab {
        fields.push(tab);
    }
    if result.creates_tab {
        fields.push(locale.get("Workflow.OverflowTab"));
    }
    if matches!(result.state, CaptureState::Added | CaptureState::Ready) {
        fields.push(locale.get(mode_key(result.link)));
    }
    if !result.explanation.is_empty() {
        fields.push(&result.explanation);
    }
    fields.join(" · ")
}

pub(super) fn mode_key(link: bool) -> &'static str {
    if link {
        "ForegroundCapture.Link"
    } else {
        "ForegroundCapture.Dock"
    }
}
