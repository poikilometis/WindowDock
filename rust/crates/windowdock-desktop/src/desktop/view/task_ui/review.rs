use std::{
    cell::{Cell, RefCell},
    io,
    ptr::null,
};

use windowdock_l10n::Locale;
use windowdock_projects::{
    DiffPreview, PullRequest, TaskServiceError, open_diff_in_editor, pull_request, worktree_diff,
};
use windows_sys::{
    Win32::{
        Foundation::HWND,
        UI::{Shell::ShellExecuteW, WindowsAndMessaging::*},
    },
    core::w,
};

use super::{Job, Review, change_counts, count_label, service_error, take_event};
use crate::desktop::{
    dialogs::DialogTemplate,
    ui::wide,
    view::dialog_widgets::{self as widgets, Dialog, Event, OK},
};

const FILES: u16 = 430;
const PREVIEW: u16 = 431;
const OPEN_EDITOR: u16 = 432;
const ISSUE: u16 = 433;
const READ_CHECKS: u16 = 434;
const MESSAGE: u16 = 435;
const CHECKS: u16 = 436;
const OPEN_CHECK: u16 = 437;
const OPEN_PR: u16 = 438;

type PreviewResult = (usize, io::Result<DiffPreview>);

struct DialogReview {
    locale: Locale,
    content: Review,
    selected: Cell<Option<usize>>,
    preview: RefCell<Option<Job<PreviewResult>>>,
    editor: RefCell<Option<Job<io::Result<()>>>>,
    checks: RefCell<Option<Job<Result<PullRequest, TaskServiceError>>>>,
}

pub(super) fn show(owner: HWND, locale: Locale, content: Review, shared: bool) -> io::Result<()> {
    let mut template = DialogTemplate::new(locale.get("TaskFlow.Review"), [464, 390]);
    widgets::label(
        &mut template,
        [10, 8, 444, 21],
        &format!(
            "{} · {}",
            content.repository.root.display(),
            content.repository.branch,
        ),
    );
    widgets::label(
        &mut template,
        [10, 32, 444, 12],
        &count_label(locale, change_counts(&content.files)),
    );
    if shared {
        widgets::label(
            &mut template,
            [10, 46, 444, 22],
            locale.get("TaskFlow.Shared"),
        );
    }
    widgets::label(
        &mut template,
        [10, 72, 444, 12],
        locale.get("TaskFlow.ChangesList"),
    );
    widgets::list(&mut template, FILES, [10, 86, 444, 91], false);
    widgets::label(
        &mut template,
        [10, 185, 444, 12],
        locale.get("TaskFlow.FileDiff"),
    );
    template.item(
        0x81,
        PREVIEW,
        [10, 200, 444, 115],
        WS_BORDER
            | WS_TABSTOP
            | WS_VSCROLL
            | WS_HSCROLL
            | (ES_MULTILINE | ES_READONLY | ES_AUTOHSCROLL | ES_AUTOVSCROLL) as u32,
        "",
    );
    template.item(0x82, MESSAGE, [10, 321, 444, 27], 0, "");
    for (id, x, width, key) in [
        (OPEN_EDITOR, 10, 128, "TaskFlow.OpenDiffInEditor"),
        (ISSUE, 146, 98, "TaskFlow.OpenIssue"),
        (READ_CHECKS, 252, 108, "TaskFlow.ReadChecks"),
        (OK, 374, 80, "BasicDialogs.Close"),
    ] {
        widgets::button(&mut template, id, [x, 361, width, 16], locale.get(key));
    }
    let dialog = DialogReview {
        locale,
        content,
        selected: Cell::new(None),
        preview: RefCell::new(None),
        editor: RefCell::new(None),
        checks: RefCell::new(None),
    };
    widgets::show(owner, template, &|window, event| {
        dialog.event(window, event)
    })
}

impl DialogReview {
    fn event(&self, dialog: Dialog, event: Event) {
        match event {
            Event::Init => {
                let labels = self.content.files.iter().map(|file| {
                    format!(
                        "{} · {}",
                        file.path,
                        self.locale.get(if file.is_new {
                            "TaskFlow.Added"
                        } else {
                            "TaskFlow.Changed"
                        }),
                    )
                });
                dialog.rows(FILES, labels, false);
                dialog.edit(PREVIEW, "", 960_000);
                dialog.enable(ISSUE, self.content.issue.is_some());
                dialog.enable(
                    READ_CHECKS,
                    self.content.repository.github_repository.is_some()
                        && self.content.repository.branch != "HEAD",
                );
                dialog.tick(65);
                self.select(dialog);
                dialog.focus(FILES);
            }
            Event::Tick => self.completed(dialog),
            Event::Command { id: FILES, code } if u32::from(code) == LBN_SELCHANGE => {
                self.select(dialog)
            }
            Event::Command {
                id: OPEN_EDITOR, ..
            } => self.open_editor(dialog),
            Event::Command {
                id: READ_CHECKS, ..
            } => self.load_checks(dialog),
            Event::Command { id: ISSUE, .. } => {
                if let Some(issue) = &self.content.issue
                    && let Err(error) = open_in_browser(dialog.hwnd(), issue)
                {
                    dialog.set_text(MESSAGE, &error.to_string());
                }
            }
            Event::Command { id: OK, .. } => dialog.done(),
            _ => {}
        }
    }

    fn select(&self, dialog: Dialog) {
        let selected = dialog
            .selected(FILES, false)
            .first()
            .copied()
            .filter(|index| *index < self.content.files.len());
        self.selected.set(selected);
        dialog.enable(
            OPEN_EDITOR,
            selected.is_some() && self.editor.borrow().is_none(),
        );
        dialog.set_text(
            PREVIEW,
            if selected.is_some() {
                self.locale.get("TaskFlow.Loading")
            } else {
                ""
            },
        );
        self.start_preview(dialog);
    }

    fn start_preview(&self, dialog: Dialog) {
        if self.preview.borrow().is_some() {
            return;
        }
        let Some(index) = self.selected.get() else {
            return;
        };
        let directory = self.content.repository.root.clone();
        let file = self.content.files[index].clone();
        let base = self.content.base.clone();
        match Job::start(None, move || {
            (index, worktree_diff(&directory, &file, Some(&base), false))
        }) {
            Ok(job) => {
                self.preview.replace(Some(job));
            }
            Err(error) => dialog.set_text(PREVIEW, &error.to_string()),
        }
    }

    fn open_editor(&self, dialog: Dialog) {
        let Some(index) = self.selected.get() else {
            return;
        };
        if self.editor.borrow().is_some() {
            return;
        }
        let directory = self.content.repository.root.clone();
        let file = self.content.files[index].clone();
        let base = self.content.base.clone();
        match Job::start(None, move || {
            open_diff_in_editor(&directory, &file, Some(&base))
        }) {
            Ok(job) => {
                self.editor.replace(Some(job));
                dialog.enable(OPEN_EDITOR, false);
                dialog.set_text(MESSAGE, self.locale.get("TaskFlow.Loading"));
            }
            Err(error) => dialog.set_text(MESSAGE, &error.to_string()),
        }
    }

    fn load_checks(&self, dialog: Dialog) {
        if self.checks.borrow().is_some() || self.content.repository.github_repository.is_none() {
            return;
        }
        let repository = self.content.repository.clone();
        match Job::start(None, move || pull_request(&repository)) {
            Ok(job) => {
                self.checks.replace(Some(job));
                dialog.enable(READ_CHECKS, false);
                dialog.set_text(MESSAGE, self.locale.get("TaskFlow.Loading"));
            }
            Err(error) => dialog.set_text(MESSAGE, &error.to_string()),
        }
    }

    fn completed(&self, dialog: Dialog) {
        let preview = take_event(&mut self.preview.borrow_mut());
        match preview {
            Ok(Some((index, result))) if self.selected.get() == Some(index) => match result {
                Ok(mut result) => {
                    if result.truncated {
                        result.text.push('\n');
                        result
                            .text
                            .push_str(self.locale.get("TaskFlow.PreviewTruncated"));
                    }
                    let text = result.text.replace("\r\n", "\n").replace('\n', "\r\n");
                    dialog.set_text(PREVIEW, &text);
                }
                Err(error) => dialog.set_text(PREVIEW, &error.to_string()),
            },
            Ok(Some(_)) => self.start_preview(dialog),
            Err(error) => dialog.set_text(PREVIEW, &error.to_string()),
            Ok(None) => {}
        }
        let editor = take_event(&mut self.editor.borrow_mut());
        if !matches!(editor, Ok(None)) {
            dialog.enable(OPEN_EDITOR, self.selected.get().is_some());
            match editor.and_then(|editor| editor.transpose()) {
                Ok(_) => dialog.set_text(MESSAGE, ""),
                Err(error) => dialog.set_text(MESSAGE, &error.to_string()),
            }
        }
        let checks = take_event(&mut self.checks.borrow_mut());
        if !matches!(checks, Ok(None)) {
            dialog.enable(READ_CHECKS, true);
            match checks {
                Ok(Some(Ok(checks))) => {
                    dialog.set_text(MESSAGE, "");
                    if let Err(error) = show_checks(
                        dialog.hwnd(),
                        self.locale,
                        &self.content.repository.head,
                        &checks,
                    ) {
                        dialog.set_text(MESSAGE, &error.to_string());
                    }
                }
                Ok(Some(Err(error))) => {
                    dialog.set_text(MESSAGE, &service_error(self.locale, error))
                }
                Err(error) => dialog.set_text(MESSAGE, &error.to_string()),
                Ok(None) => {}
            }
        }
    }
}

fn show_checks(
    owner: HWND,
    locale: Locale,
    local_head: &str,
    pull: &PullRequest,
) -> io::Result<()> {
    let mut template = DialogTemplate::new(locale.get("TaskFlow.Checks"), [464, 252]);
    let failed = pull
        .checks
        .iter()
        .filter(|check| check.status_key() == "TaskFlow.Failed")
        .count();
    let decision = match pull.review.as_str() {
        "APPROVED" => locale.get("TaskFlow.Approved"),
        "CHANGES_REQUESTED" => locale.get("TaskFlow.ChangesRequested"),
        _ => locale.get("TaskFlow.ReviewRequired"),
    };
    let state = locale
        .get("TaskFlow.PullRequest")
        .replace("{0}", &pull.number.to_string())
        .replace("{1}", decision)
        .replace("{2}", &failed.to_string());
    widgets::label(
        &mut template,
        [10, 8, 444, 18],
        &format!("{} · {state}", pull.title),
    );
    if !local_head.eq_ignore_ascii_case(&pull.head) {
        widgets::label(
            &mut template,
            [10, 27, 444, 28],
            locale.get("TaskFlow.DifferentCommit"),
        );
    }
    widgets::list(&mut template, CHECKS, [10, 59, 444, 137], false);
    template.item(0x82, MESSAGE, [10, 200, 444, 20], 0, "");
    for (id, x, width, key) in [
        (OPEN_PR, 10, 128, "TaskFlow.OpenPullRequest"),
        (OPEN_CHECK, 146, 98, "TaskFlow.OpenCheck"),
        (OK, 374, 80, "BasicDialogs.Close"),
    ] {
        widgets::button(&mut template, id, [x, 225, width, 16], locale.get(key));
    }
    let selected = |dialog: Dialog| {
        dialog
            .selected(CHECKS, false)
            .first()
            .and_then(|index| pull.checks.get(*index))
            .and_then(|check| check.url.as_ref())
    };
    widgets::show(owner, template, &|dialog, event| match event {
        Event::Init => {
            dialog.rows(
                CHECKS,
                pull.checks
                    .iter()
                    .map(|check| format!("{} · {}", check.name, locale.get(check.status_key()))),
                false,
            );
            dialog.enable(OPEN_CHECK, selected(dialog).is_some());
            dialog.focus(CHECKS);
        }
        Event::Command { id: CHECKS, code } if u32::from(code) == LBN_SELCHANGE => {
            dialog.enable(OPEN_CHECK, selected(dialog).is_some());
        }
        Event::Command {
            id: OPEN_PR | OPEN_CHECK,
            ..
        } => {
            let url = match event {
                Event::Command { id: OPEN_PR, .. } => Some(&pull.url),
                _ => selected(dialog),
            };
            if let Some(url) = url
                && let Err(error) = open_in_browser(dialog.hwnd(), url.as_str())
            {
                dialog.set_text(MESSAGE, &error.to_string());
            }
        }
        Event::Command { id: OK, .. } => dialog.done(),
        _ => {}
    })
}

fn open_in_browser(owner: HWND, url: &str) -> io::Result<()> {
    // HTTPS targets have been validated as user-selected issue or check URLs.
    let address = wide(url);
    // SAFETY: the terminated URL and owner remain valid for the shell call.
    let result = unsafe {
        ShellExecuteW(
            owner,
            w!("open"),
            address.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    };
    if result as isize > 32 {
        Ok(())
    } else {
        Err(io::Error::other("Windows could not open the link."))
    }
}
