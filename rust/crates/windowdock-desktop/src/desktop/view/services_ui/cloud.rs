use std::{
    cell::RefCell,
    io,
    ptr::null,
    sync::mpsc::{Receiver, TryRecvError},
    time::{Duration, Instant},
};

use windowdock_l10n::Locale;
use windowdock_services::cloud::{self, Agent, CloudResult, Sources, State};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        UI::{Controls::EM_SETLIMITTEXT, Shell::ShellExecuteW, WindowsAndMessaging::*},
    },
    core::w,
};

use super::{Desktop, controls::*, failure_text, localized_state};
use crate::desktop::{agent_tray::TrayAction, dialogs::DialogTemplate, ui::wide};

const REFRESH_INTERVAL: Duration = Duration::from_secs(90);

#[derive(Default)]
pub(super) struct CloudUi {
    sources: Sources,
    pub(super) result: CloudResult,
    pending: Option<Refresh>,
    next: Option<Instant>,
}

struct Refresh {
    sources: Sources,
    receive: Receiver<CloudResult>,
}

impl Refresh {
    fn start(sources: Sources, previous: Vec<Agent>) -> io::Result<Self> {
        let selected = sources.clone();
        let receive = work("windowdock-cloud-agents", move || {
            cloud::refresh(&selected, &previous)
        })?;
        Ok(Self { sources, receive })
    }

    fn poll(&self) -> Option<CloudResult> {
        match self.receive.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Disconnected) => Some(CloudResult::default()),
            Err(TryRecvError::Empty) => None,
        }
    }
}

impl Desktop {
    fn cloud_sources(&self) -> Sources {
        let settings = &self.session.profile.settings;
        Sources::new(
            settings
                .cloud_copilot_repositories
                .as_deref()
                .unwrap_or_default(),
            settings.track_claude_cloud,
        )
    }

    pub(in crate::desktop::view) fn open_cloud_agents(
        &mut self,
        select: Option<&Agent>,
    ) -> io::Result<bool> {
        let sources = self.cloud_sources();
        self.card.take();
        let result = if sources == self.services.cloud.sources {
            self.services.cloud.result.clone()
        } else {
            CloudResult::default()
        };
        let Some((updated, cached)) =
            edit(self.window, self.locale, sources, result, select.cloned())?
        else {
            return Ok(false);
        };
        let settings = &mut self.session.profile.settings;
        settings.cloud_copilot_repositories =
            (!updated.repositories().is_empty()).then(|| updated.repositories().join("\n"));
        settings.track_claude_cloud = updated.claude;
        self.session.changed();
        let state = &mut self.services.cloud;
        state.pending.take();
        if let Some(result) = cached {
            state.result = result;
            state.sources = updated;
            state.next = Some(Instant::now() + REFRESH_INTERVAL);
        } else {
            state.next = None;
        }
        self.poll_cloud_agents();
        Ok(false)
    }

    pub(super) fn poll_cloud_agents(&mut self) {
        let sources = self.cloud_sources();
        let state = &mut self.services.cloud;
        if state.sources != sources {
            state.sources = sources.clone();
            state.result = CloudResult::default();
            state.next = None;
        }
        if let Some(pending) = &state.pending
            && let Some(result) = pending.poll()
        {
            if pending.sources == sources {
                let completion = self.session.profile.settings.notify_on_completion;
                let changed = result.agents.iter().find(|item| {
                    (item.state.needs_attention() || completion && item.state == State::Done)
                        && state
                            .result
                            .agents
                            .iter()
                            .any(|old| old.same_session(item) && old.state != item.state)
                });
                if let Some(changed) = changed
                    && let Some(tray) = &mut self.tray
                {
                    let caption = format!(
                        "{} · {}\n{}",
                        changed.provider.name(),
                        localized_state(self.locale, changed.state.key()),
                        changed.display_name()
                    );
                    tray.notify(TrayAction::Cloud(Box::new(changed.clone())), &caption);
                }
                state.result = result;
            }
            state.pending.take();
        }
        if !sources.is_empty()
            && state.pending.is_none()
            && state.next.is_none_or(|next| Instant::now() >= next)
        {
            state.next = Some(Instant::now() + REFRESH_INTERVAL);
            state.pending = Refresh::start(sources, state.result.agents.clone()).ok();
        }
    }
}

const REPOSITORIES: u16 = 101;
const CLAUDE: u16 = 102;
const REFRESH: u16 = 103;
const OPEN: u16 = 104;
const PULL: u16 = 105;
const FILTER: u16 = 106;
const AGENTS: u16 = 107;
const STATUS: u16 = 108;
const MAX_REPOSITORY_TEXT: usize = 1200;

struct CloudEditor {
    locale: Locale,
    sources: Sources,
    result: CloudResult,
    refreshed: Option<Sources>,
    target: Option<Agent>,
    visible: Vec<usize>,
    pending: Option<Refresh>,
    saved: Option<Sources>,
}

impl CloudEditor {
    fn read_sources(&self, window: HWND) -> Option<Sources> {
        let repositories = read_text(window, REPOSITORIES, MAX_REPOSITORY_TEXT);
        let sources = Sources::new(&repositories, checked(window, CLAUDE));
        if !repositories.trim().is_empty() && sources.repositories().is_empty() {
            set_text(
                window,
                STATUS,
                self.locale.get("AgentServices.BadRepositories"),
            );
            None
        } else {
            Some(sources)
        }
    }

    fn fill(&mut self, window: HWND) {
        let waiting_only = checked(window, FILTER);
        send(window, AGENTS, WM_SETREDRAW, 0, 0);
        send(window, AGENTS, LB_RESETCONTENT, 0, 0);
        self.visible.clear();
        let mut selected = 0;
        for (index, item) in self.result.agents.iter().enumerate() {
            if waiting_only && !item.state.needs_attention() {
                continue;
            }
            let state = localized_state(self.locale, item.state.key());
            let repository = if item.repository.is_empty() {
                String::new()
            } else {
                format!(" · {}", item.repository)
            };
            let label = format!(
                "{} · {}{} · {state}",
                item.display_name(),
                item.provider.name(),
                repository,
            );
            add_string(window, AGENTS, LB_ADDSTRING, &label);
            if self
                .target
                .as_ref()
                .is_some_and(|target| target.same_session(item))
            {
                selected = self.visible.len();
            }
            self.visible.push(index);
        }
        if !self.visible.is_empty() {
            send(window, AGENTS, LB_SETCURSEL, selected, 0);
        }
        send(window, AGENTS, WM_SETREDRAW, 1, 0);
        // SAFETY: Repaint requests address the list control belonging to this modal dialog.
        unsafe {
            crate::desktop::ui::redraw(GetDlgItem(window, i32::from(AGENTS)));
        }
        let message = if self.result.errors.is_empty() {
            if self.visible.is_empty() {
                self.locale.get("AgentServices.NoCloudAgents").to_owned()
            } else {
                String::new()
            }
        } else {
            self.result
                .errors
                .iter()
                .map(|error| failure_text(self.locale, &error.source, error.failure))
                .collect::<Vec<_>>()
                .join("\r\n")
        };
        set_text(window, STATUS, &message);
        self.update_buttons(window);
    }

    fn selection(&self, window: HWND) -> Option<&Agent> {
        let index = usize::try_from(send(window, AGENTS, LB_GETCURSEL, 0, 0)).ok()?;
        self.visible
            .get(index)
            .and_then(|index| self.result.agents.get(*index))
    }

    fn update_buttons(&self, window: HWND) {
        let selection = self.selection(window);
        enable(
            window,
            OPEN,
            selection.is_some_and(|item| item.session_url.is_some()),
        );
        enable(
            window,
            PULL,
            selection.is_some_and(|item| item.pull_request_url.is_some()),
        );
    }

    fn launch(&self, window: HWND, pull: bool) {
        let link = self.selection(window).and_then(|item| {
            if pull {
                item.pull_request_url.as_ref()
            } else {
                item.session_url.as_ref()
            }
        });
        if let Some(url) = link {
            // SAFETY: Cloud parsing generates or validates the exact HTTPS host before
            // exposing a link. The user explicitly invoked this selection's hyperlink.
            let result = unsafe {
                ShellExecuteW(
                    window,
                    w!("open"),
                    wide(url.as_str()).as_ptr(),
                    null(),
                    null(),
                    SW_SHOWNORMAL,
                )
            };
            if result as isize <= 32 {
                set_text(window, STATUS, self.locale.get("AgentServices.Unavailable"));
            }
        }
    }

    fn refresh(&mut self, window: HWND) {
        if self.pending.is_some() {
            return;
        }
        let Some(sources) = self.read_sources(window) else {
            return;
        };
        let previous = if self.refreshed.as_ref().unwrap_or(&self.sources) == &sources {
            self.result.agents.clone()
        } else {
            Vec::new()
        };
        match Refresh::start(sources, previous) {
            Ok(pending) => {
                self.pending = Some(pending);
                self.target = self.selection(window).cloned();
                for id in [
                    REPOSITORIES,
                    CLAUDE,
                    REFRESH,
                    FILTER,
                    AGENTS,
                    OPEN,
                    PULL,
                    IDOK as u16,
                ] {
                    enable(window, id, false);
                }
                set_text(window, STATUS, self.locale.get("AgentServices.Loading"));
            }
            Err(_) => set_text(window, STATUS, self.locale.get("AgentServices.Unavailable")),
        }
    }

    fn tick(&mut self, window: HWND) {
        if let Some(pending) = &self.pending
            && let Some(result) = pending.poll()
        {
            self.refreshed = Some(pending.sources.clone());
            self.result = result;
            self.pending = None;
            for id in [REPOSITORIES, CLAUDE, REFRESH, FILTER, AGENTS, IDOK as u16] {
                enable(window, id, true);
            }
            self.fill(window);
        }
    }
}

fn edit(
    owner: HWND,
    locale: Locale,
    sources: Sources,
    result: CloudResult,
    target: Option<Agent>,
) -> io::Result<Option<(Sources, Option<CloudResult>)>> {
    let mut dialog = DialogTemplate::new(locale.get("CloudAgents.Title"), [408, 259]);
    label_item(
        &mut dialog,
        [10, 9, 388, 11],
        locale.get("AgentServices.CopilotRepositories"),
    );
    edit_item(&mut dialog, REPOSITORIES, [10, 22, 388, 38], true, false);
    checkbox_item(
        &mut dialog,
        CLAUDE,
        [10, 64, 388, 14],
        "Claude Managed Agents",
    );
    label_item(
        &mut dialog,
        [10, 81, 388, 23],
        locale.get("AgentServices.CloudHelp"),
    );
    button_item(
        &mut dialog,
        REFRESH,
        [10, 106, 92, 16],
        locale.get("AgentServices.Refresh"),
    );
    button_item(
        &mut dialog,
        OPEN,
        [108, 106, 120, 16],
        locale.get("AgentServices.OpenSession"),
    );
    button_item(
        &mut dialog,
        PULL,
        [234, 106, 164, 16],
        locale.get("AgentServices.OpenPullRequest"),
    );
    checkbox_item(
        &mut dialog,
        FILTER,
        [10, 125, 388, 14],
        locale.get("AgentServices.WaitingOnly"),
    );
    dialog.item(
        0x83,
        AGENTS,
        [10, 142, 388, 63],
        LBS_NOTIFY as u32 | WS_TABSTOP | WS_BORDER | WS_VSCROLL,
        "",
    );
    label_control(&mut dialog, STATUS, [10, 208, 388, 24]);
    standard_buttons(&mut dialog, locale, 408, 235);
    let editor = RefCell::new(CloudEditor {
        locale,
        sources,
        result,
        refreshed: None,
        target,
        visible: Vec::new(),
        pending: None,
        saved: None,
    });
    // SAFETY: The editor remains live for the complete modal callback lifetime.
    unsafe { dialog.show(owner, Some(editor_proc), (&raw const editor) as LPARAM)? };
    let editor = editor.into_inner();
    Ok(editor.saved.map(|saved| {
        let cached = (editor.refreshed.as_ref() == Some(&saved)).then_some(editor.result);
        (saved, cached)
    }))
}

unsafe extern "system" fn editor_proc(
    window: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> isize {
    // SAFETY: The dialog lifetime covers its state and controls. RefCell prevents
    // reentrant control notifications from aliasing an active mutable editor.
    unsafe {
        if msg == WM_INITDIALOG {
            SetWindowLongPtrW(window, GWLP_USERDATA, lparam);
            let mut editor = (&*(lparam as *const RefCell<CloudEditor>)).borrow_mut();
            send(
                window,
                REPOSITORIES,
                EM_SETLIMITTEXT,
                MAX_REPOSITORY_TEXT,
                0,
            );
            set_text(
                window,
                REPOSITORIES,
                &editor.sources.repositories().join("\r\n"),
            );
            set_check(window, CLAUDE, editor.sources.claude);
            editor.fill(window);
            SetTimer(window, TICK, 125, None);
            return 1;
        }
        let state = GetWindowLongPtrW(window, GWLP_USERDATA) as *const RefCell<CloudEditor>;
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
                match id {
                    REFRESH => editor.refresh(window),
                    OPEN | PULL => editor.launch(window, id == PULL),
                    FILTER => {
                        editor.target = editor.selection(window).cloned();
                        editor.fill(window);
                    }
                    AGENTS if ((wparam >> 16) as u16) == LBN_DBLCLK as u16 => {
                        editor.launch(window, false)
                    }
                    AGENTS => editor.update_buttons(window),
                    id if id == IDOK as u16 && editor.pending.is_none() => {
                        if let Some(sources) = editor.read_sources(window) {
                            editor.saved = Some(sources);
                            EndDialog(window, 1);
                        }
                    }
                    _ => return cancel(window, msg, wparam),
                }
            }
            _ => return cancel(window, msg, wparam),
        }
    }
    1
}
