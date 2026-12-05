use std::{
    cell::RefCell,
    collections::HashSet,
    io,
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, TryRecvError},
};

use windowdock_agent::current_ticks;
use windowdock_l10n::Locale;
use windowdock_projects::{GitRepository, ProjectProfile, read_projects, worktree_changes};
use windowdock_services::{summary, timestamp};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::{Controls::EM_SETLIMITTEXT, WindowsAndMessaging::*},
};

use super::{Desktop, controls::*, failure_text, localized_state};
use crate::desktop::dialogs::DialogTemplate;

const SCOPE: u16 = 101;
const MODEL: u16 = 102;
const EVENTS: u16 = 103;
const CHANGES: u16 = 104;
const PREVIEW: u16 = 105;
const GENERATE: u16 = 106;
const INPUT: u16 = 107;
const ANSWER: u16 = 108;
const STATUS: u16 = 109;
const MAX_UTF16_INPUT: usize = summary::MAX_CONTEXT_CHARACTERS * 2;
const MAX_UTF16_MODEL: usize = summary::MAX_MODEL_CHARACTERS * 2;

impl Desktop {
    pub(super) fn project_summary(&mut self) -> io::Result<bool> {
        let scopes = scope_data(self)?;
        let model = self
            .session
            .profile
            .settings
            .ollama_model
            .as_deref()
            .unwrap_or_default();
        if let Some(model) = edit(self.window, self.locale, scopes, model)? {
            self.session.profile.settings.ollama_model = (!model.is_empty()).then_some(model);
            self.session.changed();
        }
        Ok(false)
    }
}

#[derive(Clone)]
struct Scope {
    name: String,
    events: Vec<String>,
    git: Vec<GitFolder>,
}

#[derive(Clone)]
struct GitFolder {
    path: PathBuf,
    base: Option<String>,
}

fn scope_data(desktop: &Desktop) -> io::Result<Vec<Scope>> {
    let profile = &desktop.session.profile;
    let projects = read_projects(profile)?;
    let mut scopes = vec![scope(desktop, None, &profile.settings.current().name)];
    scopes.extend(
        projects
            .iter()
            .map(|project| scope(desktop, Some(project), &project.name)),
    );
    Ok(scopes)
}

fn scope(desktop: &Desktop, project: Option<&ProjectProfile>, name: &str) -> Scope {
    let session = &desktop.session;
    let workspace = &session.profile.settings.selected_workspace;
    let panels: Vec<_> = session
        .live_panels()
        .filter(|panel| match project {
            Some(project) => panel.project_id.as_ref() == Some(&project.id),
            None => &panel.workspace_id == workspace,
        })
        .collect();
    let ids: HashSet<_> = panels.iter().map(|panel| panel.id.as_str()).collect();
    let now = current_ticks();
    let events = desktop
        .agents
        .as_ref()
        .into_iter()
        .flat_map(|agents| agents.inbox.recent(now))
        .filter(|item| {
            item.panel_id.as_deref().is_some_and(|id| ids.contains(id))
                || project.is_some_and(|project| item.project_key.as_ref() == Some(&project.id))
        })
        .take(40)
        .map(|event| {
            let date = timestamp(event.received_utc)
                .map(|date| date.to_string())
                .unwrap_or_default();
            let label = event
                .project_label
                .as_deref()
                .or(event.panel_label.as_deref())
                .unwrap_or_default();
            let status = localized_state(desktop.locale, event.status.as_str());
            format!("{date} · {} · {status}", safe_line(label))
        })
        .collect();
    let mut git = Vec::new();
    let mut seen = HashSet::new();
    let mut add_folder = |path: &str, base: Option<&str>| {
        if git.len() < 8 && !path.trim().is_empty() && seen.insert(path.to_lowercase()) {
            git.push(GitFolder {
                path: PathBuf::from(path),
                base: base.map(str::to_owned),
            });
        }
    };
    if let Some(project) = project {
        for command in &project.commands {
            add_folder(&command.directory, command.task_base_commit.as_deref());
        }
    }
    for panel in panels {
        let folder = panel.project_directory.as_deref().or_else(|| {
            desktop
                .agents
                .as_ref()?
                .activity
                .panel(&panel.id)?
                .directory
                .as_deref()
        });
        let command = project.and_then(|project| {
            project
                .commands
                .iter()
                .find(|command| panel.command_id.as_ref() == Some(&command.id))
        });
        let base = command.and_then(|command| command.task_base_commit.as_deref());
        if let Some(folder) = folder.or_else(|| command.map(|command| command.directory.as_str())) {
            add_folder(folder, base);
        }
    }
    Scope {
        name: name.into(),
        events,
        git,
    }
}

fn preview(scope: Scope, events: bool, changes: bool) -> String {
    let mut context = format!("{}\n", safe_line(&scope.name));
    if events {
        for item in scope.events {
            context.push_str(&item);
            context.push('\n');
        }
    }
    if changes {
        let mut visited = HashSet::new();
        for folder in scope.git {
            if let Ok(Some(checkout)) = GitRepository::worktrees(&folder.path)
                && visited.insert(path_key(&checkout.current.path))
            {
                let base = folder.base.as_deref();
                context.push_str(&format!(
                    "{} · {}\n",
                    safe_line(&checkout.repository),
                    safe_line(checkout.current.label())
                ));
                if let Ok(changes) = worktree_changes(&checkout.current.path, base) {
                    for change in changes.into_iter().take(75) {
                        context.push_str(if change.is_new || change.untracked {
                            "+ "
                        } else {
                            "~ "
                        });
                        context.push_str(&safe_line(&change.path));
                        context.push('\n');
                    }
                }
            }
        }
    }
    truncate(context, summary::MAX_CONTEXT_CHARACTERS)
}

fn safe_line(value: &str) -> String {
    value
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .take(512)
        .collect()
}

fn path_key(path: &Path) -> String {
    path.to_string_lossy()
        .trim_end_matches(['\\', '/'])
        .to_lowercase()
}

fn truncate(mut content: String, characters: usize) -> String {
    if let Some((limit, _)) = content.char_indices().nth(characters) {
        content.truncate(limit);
    }
    content
}

enum ResultText {
    Preview(String),
    Answer(Result<String, summary::Failure>),
}

struct SummaryEditor {
    locale: Locale,
    scopes: Vec<Scope>,
    model: String,
    pending: Option<Receiver<ResultText>>,
    previewed: bool,
    saved: Option<String>,
}

impl SummaryEditor {
    fn start(&mut self, window: HWND, preview_requested: bool) {
        if self.pending.is_some() {
            return;
        }
        let result = if preview_requested {
            let index =
                usize::try_from(send(window, SCOPE, CB_GETCURSEL, 0, 0)).unwrap_or_default();
            let Some(scope) = self.scopes.get(index).cloned() else {
                return;
            };
            let events = checked(window, EVENTS);
            let changes = checked(window, CHANGES);
            work("windowdock-summary-preview", move || {
                ResultText::Preview(preview(scope, events, changes))
            })
        } else {
            if !self.previewed {
                return;
            }
            let model = read_text(window, MODEL, MAX_UTF16_MODEL);
            let context = read_text(window, INPUT, MAX_UTF16_INPUT).replace("\r\n", "\n");
            let language = self.locale.name();
            work("windowdock-summary-ollama", move || {
                ResultText::Answer(summary::generate(&model, &context, language))
            })
        };
        match result {
            Ok(task) => {
                self.pending = Some(task);
                set_text(window, ANSWER, "");
                set_text(window, STATUS, self.locale.get("AgentServices.Loading"));
                self.update_buttons(window);
            }
            Err(_) => set_text(window, STATUS, self.locale.get("AgentServices.Unavailable")),
        }
    }

    fn tick(&mut self, window: HWND) {
        let Some(pending) = &self.pending else { return };
        let result = match pending.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Disconnected) => {
                ResultText::Answer(Err(super::Failure::Unavailable.into()))
            }
            Err(TryRecvError::Empty) => return,
        };
        self.pending = None;
        set_text(window, STATUS, "");
        match result {
            ResultText::Preview(preview) => {
                self.previewed = true;
                set_text(window, INPUT, &preview.replace('\n', "\r\n"));
            }
            ResultText::Answer(Ok(answer)) => {
                set_text(
                    window,
                    ANSWER,
                    &answer.replace("\r\n", "\n").replace('\n', "\r\n"),
                );
            }
            ResultText::Answer(Err(summary::Failure::LocalModelRequired)) => set_text(
                window,
                STATUS,
                self.locale.get("AgentServices.OllamaLocalModelRequired"),
            ),
            ResultText::Answer(Err(summary::Failure::Request(error))) => {
                set_text(window, STATUS, &failure_text(self.locale, "Ollama", error))
            }
        }
        self.update_buttons(window);
    }

    fn update_buttons(&self, window: HWND) {
        let idle = self.pending.is_none();
        for id in [SCOPE, MODEL, EVENTS, CHANGES, INPUT, PREVIEW, IDOK as u16] {
            enable(window, id, idle);
        }
        enable(
            window,
            GENERATE,
            idle && self.previewed
                && !read_text(window, MODEL, MAX_UTF16_MODEL).trim().is_empty()
                && !read_text(window, INPUT, MAX_UTF16_INPUT).trim().is_empty(),
        );
    }
}

fn edit(
    owner: HWND,
    locale: Locale,
    scopes: Vec<Scope>,
    model: &str,
) -> io::Result<Option<String>> {
    let mut dialog = DialogTemplate::new(locale.get("AgentServices.Summary"), [418, 330]);
    label_item(
        &mut dialog,
        [10, 9, 194, 11],
        locale.get("AgentServices.SummaryScope"),
    );
    label_item(
        &mut dialog,
        [212, 9, 196, 11],
        locale.get("AgentServices.Model"),
    );
    dialog.item(
        0x85,
        SCOPE,
        [10, 22, 194, 94],
        CBS_DROPDOWNLIST as u32 | WS_TABSTOP | WS_VSCROLL,
        "",
    );
    edit_item(&mut dialog, MODEL, [212, 22, 196, 14], false, false);
    checkbox_item(
        &mut dialog,
        EVENTS,
        [10, 42, 194, 14],
        locale.get("AgentServices.IncludeEvents"),
    );
    checkbox_item(
        &mut dialog,
        CHANGES,
        [212, 42, 196, 14],
        locale.get("AgentServices.IncludeChanges"),
    );
    button_item(
        &mut dialog,
        PREVIEW,
        [10, 61, 110, 16],
        locale.get("AgentServices.Preview"),
    );
    button_item(
        &mut dialog,
        GENERATE,
        [126, 61, 138, 16],
        locale.get("AgentServices.Generate"),
    );
    label_item(
        &mut dialog,
        [10, 82, 398, 11],
        locale.get("AgentServices.Context"),
    );
    edit_item(&mut dialog, INPUT, [10, 95, 398, 82], true, false);
    label_item(
        &mut dialog,
        [10, 182, 398, 11],
        locale.get("AgentServices.Result"),
    );
    edit_item(&mut dialog, ANSWER, [10, 195, 398, 69], true, true);
    label_item(
        &mut dialog,
        [10, 270, 398, 17],
        locale.get("AgentServices.OllamaHelp"),
    );
    label_control(&mut dialog, STATUS, [10, 289, 398, 13]);
    standard_buttons(&mut dialog, locale, 418, 306);
    let state = RefCell::new(SummaryEditor {
        locale,
        scopes,
        model: truncate(model.to_owned(), summary::MAX_MODEL_CHARACTERS),
        pending: None,
        previewed: false,
        saved: None,
    });
    // SAFETY: The editor remains live for every call made during the modal dialog.
    unsafe { dialog.show(owner, Some(editor_proc), (&raw const state) as LPARAM)? };
    Ok(state.into_inner().saved)
}

unsafe extern "system" fn editor_proc(
    window: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> isize {
    // SAFETY: The stack state pointer outlives the modal dialog. RefCell prevents
    // reentrant control notifications from aliasing an active mutable editor.
    unsafe {
        if msg == WM_INITDIALOG {
            SetWindowLongPtrW(window, GWLP_USERDATA, lparam);
            let editor = (&*(lparam as *const RefCell<SummaryEditor>)).borrow();
            for scope in &editor.scopes {
                add_string(window, SCOPE, CB_ADDSTRING, &scope.name);
            }
            send(window, SCOPE, CB_SETCURSEL, 0, 0);
            send(window, MODEL, EM_SETLIMITTEXT, MAX_UTF16_MODEL, 0);
            send(window, INPUT, EM_SETLIMITTEXT, MAX_UTF16_INPUT, 0);
            set_check(window, EVENTS, true);
            set_check(window, CHANGES, true);
            set_text(window, MODEL, &editor.model);
            editor.update_buttons(window);
            SetTimer(window, TICK, 125, None);
            return 1;
        }
        let state = GetWindowLongPtrW(window, GWLP_USERDATA) as *const RefCell<SummaryEditor>;
        let Some(state) = state.as_ref() else {
            return 0;
        };
        let Ok(mut editor) = state.try_borrow_mut() else {
            return 0;
        };
        match msg {
            WM_TIMER if wparam == TICK => editor.tick(window),
            WM_COMMAND => {
                let id = wparam as u16;
                let notification = (wparam >> 16) as u16;
                match id {
                    PREVIEW | GENERATE => editor.start(window, id == PREVIEW),
                    EVENTS | CHANGES => invalidate(window, &mut editor),
                    SCOPE if notification == CBN_SELCHANGE as u16 => {
                        invalidate(window, &mut editor)
                    }
                    MODEL | INPUT if notification == EN_CHANGE as u16 => {
                        editor.update_buttons(window)
                    }
                    id if id == IDOK as u16 && editor.pending.is_none() => {
                        let model = read_text(window, MODEL, MAX_UTF16_MODEL).trim().to_owned();
                        editor.saved = Some(truncate(model, summary::MAX_MODEL_CHARACTERS));
                        EndDialog(window, 1);
                    }
                    _ => return cancel(window, msg, wparam),
                }
            }
            _ => return cancel(window, msg, wparam),
        }
    }
    1
}

fn invalidate(window: HWND, editor: &mut SummaryEditor) {
    editor.previewed = false;
    set_text(window, INPUT, "");
    set_text(window, ANSWER, "");
    editor.update_buttons(window);
}
