use std::{
    cell::{Cell, RefCell},
    env, io,
    path::{Path, PathBuf},
};

use windowdock_l10n::Locale;
use windowdock_projects::{
    GitRepository, IssueInfo, IssueProvider, TaskServiceError, expand_environment, lookup_issue,
    parse_issue_link, propose_task_branch,
};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{
        CBN_SELCHANGE, EN_CHANGE, ES_AUTOHSCROLL, ES_PASSWORD, WS_BORDER, WS_TABSTOP,
    },
};

use super::{Job, Launcher, TaskRequest, service_error, take_event};
use crate::desktop::{
    dialogs::{DialogTemplate, pick_directory},
    view::dialog_widgets::{self as widgets, Dialog, Event, OK},
};

#[cfg(test)]
#[path = "wizard_tests.rs"]
mod tests;

const LAUNCHER: u16 = 410;
const ROOT: u16 = 411;
const BROWSE: u16 = 412;
const LOAD: u16 = 413;
const BASE: u16 = 414;
const ISSUE: u16 = 415;
const TOKEN: u16 = 416;
const LOOKUP: u16 = 417;
const LABEL: u16 = 418;
const BRANCH: u16 = 419;
const DESTINATION: u16 = 420;
const MESSAGE: u16 = 421;

const PATH_LIMIT: usize = 4096;
const NAME_LIMIT: usize = 100;
const ISSUE_LIMIT: usize = 2048;
const TOKEN_LIMIT: usize = 1024;

type ReadRepository = (String, io::Result<GitRepository>);
type IssueResult = Result<IssueInfo, TaskServiceError>;

struct Wizard<'a> {
    locale: Locale,
    launchers: &'a [Launcher],
    writing: Cell<bool>,
    repository: RefCell<Option<(String, GitRepository)>>,
    next_repo: RefCell<Option<Job<ReadRepository>>>,
    issue_lookup: RefCell<Option<Job<IssueResult>>>,
    suggested_branch: RefCell<String>,
    suggested_folder: RefCell<String>,
    result: RefCell<Option<TaskRequest>>,
}

pub(super) fn show(
    owner: HWND,
    locale: Locale,
    launchers: &[Launcher],
    preferred: usize,
) -> io::Result<Option<TaskRequest>> {
    let mut template = DialogTemplate::new(locale.get("TaskFlow.NewAgent"), [464, 312]);
    widgets::label(
        &mut template,
        [10, 11, 130, 13],
        locale.get("TaskFlow.Launcher"),
    );
    widgets::combo(&mut template, LAUNCHER, [145, 8, 309, 128]);
    input_row(&mut template, locale, ROOT, "TaskFlow.Repository", 34, 220);
    widgets::button(
        &mut template,
        BROWSE,
        [373, 34, 81, 16],
        locale.get("BackgroundWindow.Browse"),
    );
    widgets::button(
        &mut template,
        LOAD,
        [145, 56, 122, 17],
        locale.get("TaskFlow.ReadBranches"),
    );
    widgets::label(
        &mut template,
        [10, 82, 130, 13],
        locale.get("TaskFlow.BaseBranch"),
    );
    widgets::combo(&mut template, BASE, [145, 79, 309, 102]);
    input_row(
        &mut template,
        locale,
        ISSUE,
        "TaskFlow.IssueOptional",
        104,
        220,
    );
    widgets::button(
        &mut template,
        LOOKUP,
        [373, 104, 81, 16],
        locale.get("TaskFlow.LoadIssue"),
    );
    widgets::label(
        &mut template,
        [10, 129, 130, 14],
        locale.get("TaskFlow.LinearToken"),
    );
    template.item(
        0x81,
        TOKEN,
        [145, 126, 309, 15],
        WS_BORDER | WS_TABSTOP | (ES_AUTOHSCROLL | ES_PASSWORD) as u32,
        "",
    );
    input_row(&mut template, locale, LABEL, "TaskFlow.Label", 152, 309);
    input_row(
        &mut template,
        locale,
        BRANCH,
        "TaskFlow.NewBranch",
        175,
        309,
    );
    input_row(
        &mut template,
        locale,
        DESTINATION,
        "TaskFlow.WorktreeFolder",
        198,
        309,
    );
    widgets::label(
        &mut template,
        [10, 220, 444, 26],
        locale.get("TaskFlow.WorktreeHelp"),
    );
    template.item(0x82, MESSAGE, [10, 251, 444, 32], 0, "");
    // Keep the create label readable at locales with longer translations.
    widgets::button(
        &mut template,
        OK,
        [239, 288, 127, 16],
        locale.get("TaskFlow.CreateAndLaunch"),
    );
    widgets::button(
        &mut template,
        widgets::CANCEL,
        [374, 288, 80, 16],
        locale.get("EditorWindow.Cancel"),
    );
    let wizard = Wizard {
        locale,
        launchers,
        writing: Cell::new(false),
        repository: RefCell::new(None),
        next_repo: RefCell::new(None),
        issue_lookup: RefCell::new(None),
        suggested_branch: RefCell::new(String::new()),
        suggested_folder: RefCell::new(String::new()),
        result: RefCell::new(None),
    };
    widgets::show(owner, template, &|dialog, event| {
        wizard.event(dialog, event, preferred)
    })?;
    Ok(wizard.result.into_inner())
}

fn input_row(
    template: &mut DialogTemplate,
    locale: Locale,
    id: u16,
    key: &str,
    y: u16,
    width: u16,
) {
    widgets::label(template, [10, y + 2, 130, 15], locale.get(key));
    widgets::input(template, id, [145, y, width, 15]);
}

impl Wizard<'_> {
    fn event(&self, dialog: Dialog, event: Event, preferred: usize) {
        if self.writing.get() {
            return;
        }
        match event {
            Event::Init => {
                self.writing.set(true);
                dialog.options(
                    LAUNCHER,
                    self.launchers
                        .iter()
                        .map(|launcher| launcher.label.as_str()),
                    preferred,
                );
                dialog.edit(
                    ROOT,
                    &self.launchers[preferred].command.directory,
                    PATH_LIMIT,
                );
                dialog.edit(ISSUE, "", ISSUE_LIMIT);
                dialog.edit(TOKEN, "", TOKEN_LIMIT);
                dialog.edit(LABEL, "", NAME_LIMIT);
                dialog.edit(BRANCH, "", NAME_LIMIT);
                dialog.edit(DESTINATION, "", PATH_LIMIT);
                self.writing.set(false);
                dialog.tick(65);
                self.load_repository(dialog);
                self.refresh(dialog);
                dialog.focus(LABEL);
            }
            Event::Tick => self.completed(dialog),
            Event::Command { id: LAUNCHER, code } if u32::from(code) == CBN_SELCHANGE => {
                if let Some(launcher) = dialog
                    .choice(LAUNCHER)
                    .and_then(|index| self.launchers.get(index))
                {
                    self.write(dialog, ROOT, &launcher.command.directory);
                    self.load_repository(dialog);
                }
            }
            Event::Command { id: BROWSE, .. } => {
                match pick_directory(dialog.hwnd(), self.locale.get("TaskFlow.Repository")) {
                    Ok(Some(directory)) => {
                        self.write(dialog, ROOT, &directory.to_string_lossy());
                        self.load_repository(dialog);
                    }
                    Ok(None) => {}
                    Err(error) => dialog.set_text(MESSAGE, &error.to_string()),
                }
            }
            Event::Command { id: LOAD, .. } => self.load_repository(dialog),
            Event::Command { id: LOOKUP, .. } => self.lookup(dialog),
            Event::Command { id: OK, .. } => self.accept(dialog),
            Event::Command { id: LABEL, code } if u32::from(code) == EN_CHANGE => {
                let name = dialog.text(LABEL, NAME_LIMIT);
                self.suggest_branch(dialog, &propose_task_branch(&name));
            }
            Event::Command { id: BRANCH, code } if u32::from(code) == EN_CHANGE => {
                self.suggest_destination(dialog)
            }
            Event::Command {
                id: ROOT | DESTINATION | ISSUE,
                code,
            } if u32::from(code) == EN_CHANGE => self.refresh(dialog),
            Event::Command { id: BASE, code } if u32::from(code) == CBN_SELCHANGE => {
                self.refresh(dialog)
            }
            _ => {}
        }
    }

    fn write(&self, dialog: Dialog, id: u16, text: &str) {
        self.writing.set(true);
        dialog.set_text(id, text);
        self.writing.set(false);
    }

    fn load_repository(&self, dialog: Dialog) {
        let directory = dialog.text(ROOT, PATH_LIMIT).trim().to_owned();
        if directory.is_empty() || self.next_repo.borrow().is_some() {
            return;
        }
        self.repository.borrow_mut().take();
        dialog.options(BASE, std::iter::empty::<&str>(), 0);
        match Job::start(None, move || {
            let repository = GitRepository::inspect(Path::new(&directory));
            (directory, repository)
        }) {
            Ok(job) => {
                self.next_repo.replace(Some(job));
                dialog.set_text(MESSAGE, self.locale.get("TaskFlow.Loading"));
            }
            Err(error) => dialog.set_text(MESSAGE, &error.to_string()),
        }
        self.refresh(dialog);
    }

    fn lookup(&self, dialog: Dialog) {
        if self.issue_lookup.borrow().is_some() {
            return;
        }
        let Some(issue) = parse_issue_link(&dialog.text(ISSUE, ISSUE_LIMIT)) else {
            dialog.set_text(MESSAGE, self.locale.get("TaskFlow.InvalidIssue"));
            return;
        };
        let directory = self
            .repository
            .borrow()
            .as_ref()
            .map(|(_, repository)| repository.root.clone())
            .or_else(|| env::current_dir().ok());
        let Some(directory) = directory else {
            return;
        };
        let token = if issue.provider == IssueProvider::Linear {
            dialog.text(TOKEN, TOKEN_LIMIT)
        } else {
            String::new()
        };
        self.write(dialog, TOKEN, "");
        match Job::start(None, move || lookup_issue(&issue, &directory, Some(&token))) {
            Ok(job) => {
                self.issue_lookup.replace(Some(job));
                dialog.set_text(MESSAGE, self.locale.get("TaskFlow.Loading"));
            }
            Err(error) => dialog.set_text(MESSAGE, &error.to_string()),
        }
        self.refresh(dialog);
    }

    fn completed(&self, dialog: Dialog) {
        let loaded = take_event(&mut self.next_repo.borrow_mut());
        match loaded {
            Ok(Some((input, Ok(repository)))) if input == dialog.text(ROOT, PATH_LIMIT).trim() => {
                let selected = repository
                    .bases
                    .iter()
                    .position(|branch| *branch == repository.branch)
                    .unwrap_or_default();
                dialog.options(BASE, &repository.bases, selected);
                dialog.set_text(MESSAGE, &repository.root.to_string_lossy());
                self.repository.replace(Some((input, repository)));
                self.suggest_destination(dialog);
            }
            Ok(Some((_, Err(error)))) | Err(error) => {
                dialog.set_text(MESSAGE, &error.to_string());
                self.refresh(dialog);
            }
            Ok(Some(_)) => self.refresh(dialog),
            Ok(None) => {}
        }
        let issue = take_event(&mut self.issue_lookup.borrow_mut());
        match issue {
            Ok(Some(Ok(info))) => {
                self.write(dialog, ISSUE, info.url.as_str());
                dialog.set_text(MESSAGE, &info.title);
                if dialog.text(LABEL, NAME_LIMIT).trim().is_empty() {
                    let name: String = info.title.chars().take(NAME_LIMIT).collect();
                    self.write(dialog, LABEL, &name);
                    self.suggest_branch(dialog, &propose_task_branch(&name));
                }
                if let Some(branch) = info
                    .suggested_branch
                    .filter(|branch| branch.encode_utf16().count() <= NAME_LIMIT)
                {
                    self.suggest_branch(dialog, &branch);
                }
                self.refresh(dialog);
            }
            Ok(Some(Err(error))) => {
                dialog.set_text(MESSAGE, &service_error(self.locale, error));
                self.refresh(dialog);
            }
            Err(error) => {
                dialog.set_text(MESSAGE, &error.to_string());
                self.refresh(dialog);
            }
            Ok(None) => {}
        }
    }

    fn suggest_branch(&self, dialog: Dialog, suggestion: &str) {
        let current = dialog.text(BRANCH, NAME_LIMIT);
        if current.trim().is_empty() || *self.suggested_branch.borrow() == current {
            self.write(dialog, BRANCH, suggestion);
        }
        self.suggested_branch.replace(suggestion.to_owned());
        self.suggest_destination(dialog);
    }

    fn suggest_destination(&self, dialog: Dialog) {
        let branch = dialog.text(BRANCH, NAME_LIMIT);
        let suggestion = self
            .repository
            .borrow()
            .as_ref()
            .filter(|_| !branch.trim().is_empty())
            .map(|(_, repository)| repository.default_directory(branch.trim()));
        if let Some(suggestion) = suggestion {
            let current = dialog.text(DESTINATION, PATH_LIMIT);
            let suggestion = suggestion.to_string_lossy();
            if current.trim().is_empty() || *self.suggested_folder.borrow() == current {
                self.write(dialog, DESTINATION, &suggestion);
            }
            self.suggested_folder.replace(suggestion.into_owned());
        }
        self.refresh(dialog);
    }

    fn refresh(&self, dialog: Dialog) {
        let loading = self.next_repo.borrow().is_some();
        let lookup = self.issue_lookup.borrow().is_some();
        let directory = dialog.text(ROOT, PATH_LIMIT);
        let issue_text = dialog.text(ISSUE, ISSUE_LIMIT);
        let issue = parse_issue_link(&issue_text);
        let loaded = self
            .repository
            .borrow()
            .as_ref()
            .is_some_and(|(path, repository)| {
                path == directory.trim()
                    && dialog
                        .choice(BASE)
                        .is_some_and(|index| index < repository.bases.len())
            });
        for id in [LAUNCHER, BROWSE, ROOT] {
            dialog.enable(id, !loading);
        }
        dialog.enable(LOAD, !directory.trim().is_empty() && !loading);
        dialog.enable(LOOKUP, !lookup && issue.is_some());
        dialog.enable(ISSUE, !lookup);
        dialog.enable(
            TOKEN,
            !lookup
                && issue
                    .as_ref()
                    .is_some_and(|issue| issue.provider == IssueProvider::Linear),
        );
        dialog.enable(
            OK,
            loaded
                && !loading
                && !lookup
                && (issue_text.trim().is_empty() || issue.is_some())
                && !dialog.text(LABEL, NAME_LIMIT).trim().is_empty()
                && !dialog.text(BRANCH, NAME_LIMIT).trim().is_empty()
                && !dialog.text(DESTINATION, PATH_LIMIT).trim().is_empty(),
        );
    }

    fn accept(&self, dialog: Dialog) {
        let repository = self.repository.borrow();
        let Some((loaded, repo)) = repository.as_ref() else {
            return;
        };
        if loaded != dialog.text(ROOT, PATH_LIMIT).trim()
            || self.next_repo.borrow().is_some()
            || self.issue_lookup.borrow().is_some()
        {
            return;
        }
        let Some(source) = dialog.choice(BASE).and_then(|index| repo.bases.get(index)) else {
            return;
        };
        let Some(launcher) = dialog
            .choice(LAUNCHER)
            .and_then(|index| self.launchers.get(index))
        else {
            return;
        };
        let label = dialog.text(LABEL, NAME_LIMIT).trim().to_owned();
        let branch = dialog.text(BRANCH, NAME_LIMIT).trim().to_owned();
        if label.is_empty() || branch.is_empty() {
            return;
        }
        if repo.bases.contains(&branch) {
            dialog.set_text(MESSAGE, self.locale.get("TaskFlow.BranchConflict"));
            return;
        }
        let destination = PathBuf::from(expand_environment(
            dialog.text(DESTINATION, PATH_LIMIT).trim(),
        ));
        if !destination.is_absolute() {
            dialog.set_text(MESSAGE, self.locale.get("TaskFlow.AbsolutePath"));
            return;
        }
        let text = dialog.text(ISSUE, ISSUE_LIMIT);
        let issue = if text.trim().is_empty() {
            None
        } else {
            let Some(issue) = parse_issue_link(&text) else {
                dialog.set_text(MESSAGE, self.locale.get("TaskFlow.InvalidIssue"));
                return;
            };
            Some(issue.url.to_string())
        };
        self.result.replace(Some(TaskRequest {
            repository: repo.clone(),
            source: source.clone(),
            branch,
            destination,
            label,
            launcher: launcher.clone(),
            issue,
        }));
        dialog.done();
    }
}
