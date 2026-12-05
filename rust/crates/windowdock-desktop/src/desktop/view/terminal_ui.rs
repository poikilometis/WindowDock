use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{self, ErrorKind, Read, Write},
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    ptr::null,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use serde_json::json;
use windowdock_l10n::Locale;
use windowdock_profile::{SavedPanel, new_id, now_utc_ticks};
use windowdock_windows::{
    TerminalWindow, WindowHandle, enable_terminal_layout, enumerate_windows, read_terminal_history,
    reopen_terminal_layout, terminal_settings_files, terminal_tabs,
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Controls::{BST_CHECKED, CheckDlgButton, EM_SETLIMITTEXT, IsDlgButtonChecked},
        Input::KeyboardAndMouse::{EnableWindow, SetFocus},
        WindowsAndMessaging::*,
    },
};

use super::Desktop;
use crate::desktop::{
    agents::AGENT_EVENTS,
    ui::{popup, wide},
};

const CLASSIC: &str = "ConsoleWindowClass";
pub(super) const TERMINAL: &str = "CASCADIA_HOSTING_WINDOW_CLASS";
const HISTORY_LIMIT: u64 = 960_000;
const AUTO_INTERVAL: Duration = Duration::from_secs(180);
const SCAN_INTERVAL: Duration = Duration::from_secs(2);
const REPARSE_POINT: u32 = 0x400;

pub(super) struct TerminalUi {
    operation: Option<Work<Completion>>,
    automatic: Option<Work<Completion>>,
    reopening: Option<LayoutRecovery>,
    last_capture: HashMap<String, Instant>,
    next_scan: Option<Instant>,
    checked_startup: bool,
}

impl Default for TerminalUi {
    fn default() -> Self {
        Self {
            operation: None,
            automatic: None,
            reopening: None,
            last_capture: HashMap::new(),
            next_scan: Some(Instant::now() + AUTO_INTERVAL),
            checked_startup: false,
        }
    }
}

impl TerminalUi {
    pub(super) fn busy(&self) -> bool {
        self.operation.is_some() || self.automatic.is_some() || self.reopening.is_some()
    }

    pub(super) fn reopening_role(&self, id: &str) -> bool {
        self.reopening
            .as_ref()
            .is_some_and(|recovery| recovery.roles.contains(id))
    }
}

struct Work<T> {
    panel: Option<String>,
    result: mpsc::Receiver<io::Result<T>>,
    cancelled: Arc<AtomicBool>,
}

impl<T: Send + 'static> Work<T> {
    fn start(
        owner: HWND,
        panel: Option<String>,
        operation: impl FnOnce(&AtomicBool) -> io::Result<T> + Send + 'static,
    ) -> io::Result<Self> {
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancel = Arc::clone(&cancelled);
        let (send, result) = mpsc::sync_channel(1);
        let owner = owner as isize;
        thread::Builder::new()
            .name("windowdock-terminal-ui".to_owned())
            .spawn(move || {
                let result = operation(&cancel);
                if !cancel.load(Ordering::Acquire) && send.send(result).is_ok() {
                    // SAFETY: Post a payload-free wake-up to the owning UI thread. Windows
                    // rejects the message if that host has closed.
                    unsafe { PostMessageW(owner as HWND, AGENT_EVENTS, 0, 0) };
                }
            })?;
        Ok(Self {
            panel,
            result,
            cancelled,
        })
    }
}

impl<T> Work<T> {
    fn ready(&self) -> Option<io::Result<T>> {
        match self.result.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(Err(terminal_unavailable())),
        }
    }
}

impl<T> Drop for Work<T> {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

enum Completion {
    Capture,
    History {
        caption: String,
        text: String,
    },
    LayoutChoices(Vec<PathBuf>),
    LayoutSaved(bool),
    Targets {
        panel: String,
        identity: TerminalIdentity,
        key: String,
        tabs: Vec<String>,
    },
}

struct LayoutRecovery {
    roles: HashSet<String>,
    work: Work<LayoutReopen>,
    manual: bool,
}

pub(super) enum LayoutReopen {
    AlreadyRunning,
    Requested,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct TerminalIdentity {
    handle: WindowHandle,
    pid: u32,
    ticks: u64,
}

impl TerminalIdentity {
    fn open(self) -> io::Result<TerminalWindow> {
        TerminalWindow::verify(self.handle, self.pid, self.ticks)
    }
}

impl Desktop {
    pub(super) fn terminal_panel_entries(&self, id: &str) -> Vec<(String, bool)> {
        let Some(panel) = self.terminal_panel(id) else {
            return Vec::new();
        };
        let working = self.terminal_ui.operation.is_none();
        let live = self.terminal_identity(panel).is_some();
        let enabled = working && live;
        let mut entries = vec![
            (
                self.locale.get("Recovery.SaveTerminalHistory").to_owned(),
                enabled,
            ),
            (
                self.locale.get("Recovery.TerminalHistory").to_owned(),
                working && has_history(self.session.path(), id),
            ),
            (
                format!(
                    "{}{}",
                    if panel.keep_terminal_history {
                        "✓ "
                    } else {
                        ""
                    },
                    self.locale.get("Recovery.AutomaticHistory")
                ),
                live,
            ),
        ];
        if panel.class_name == TERMINAL {
            entries.push((
                self.locale.get("Recovery.TerminalTarget").to_owned(),
                enabled && !panel.hook_sessions.is_empty(),
            ));
            if !panel.terminal_targets.is_empty() {
                entries.push((
                    self.locale.get("AgentServices.OpenSession").to_owned(),
                    enabled,
                ));
            }
        }
        entries
    }

    pub(super) fn run_terminal_panel_entry(
        &mut self,
        anchor: HWND,
        id: &str,
        action: usize,
    ) -> io::Result<bool> {
        match action {
            0 => self.capture_terminal_history(id, false)?,
            1 => self.open_saved_terminal_history(id)?,
            2 => self.toggle_terminal_history(id)?,
            3 => {
                if let Some(key) = self.choose_terminal_session(anchor, id, false) {
                    self.edit_terminal_pane(id, &key)?;
                }
            }
            4 => {
                if let Some(key) = self.choose_terminal_session(anchor, id, true) {
                    self.focus_agent_panel(id, &key, None);
                }
            }
            _ => (),
        }
        Ok(false)
    }

    pub(super) fn open_terminal_layout_editor(&mut self) -> io::Result<bool> {
        self.start_terminal_operation(None, |_| {
            Ok(Completion::LayoutChoices(terminal_settings_files()))
        })?;
        Ok(false)
    }

    pub(super) fn saved_terminal_history_exists(&self, id: &str) -> bool {
        has_history(self.session.path(), id)
    }

    pub(super) fn open_saved_terminal_history(&mut self, id: &str) -> io::Result<()> {
        let panel = self.terminal_panel(id).ok_or_else(terminal_unavailable)?;
        let caption = if panel.alias.is_empty() {
            panel.title.clone()
        } else {
            panel.alias.clone()
        };
        let path = history_path(self.session.path(), id).ok_or_else(terminal_unavailable)?;
        self.start_terminal_operation(Some(id.to_owned()), move |_| {
            Ok(Completion::History {
                caption,
                text: read_snapshot(&path)?,
            })
        })
    }

    pub(super) fn edit_terminal_pane(&mut self, id: &str, key: &str) -> io::Result<()> {
        let panel = self
            .terminal_panel(id)
            .filter(|panel| {
                panel.class_name == TERMINAL
                    && panel.hook_sessions.iter().any(|session| session == key)
            })
            .ok_or_else(terminal_unavailable)?;
        let identity = self
            .terminal_identity(panel)
            .ok_or_else(terminal_unavailable)?;
        let panel = id.to_owned();
        let key = key.to_owned();
        self.start_terminal_operation(Some(panel.clone()), move |_| {
            let tabs = terminal_tabs(&identity.open()?)?;
            Ok(Completion::Targets {
                panel,
                identity,
                key,
                tabs,
            })
        })
    }

    pub(in crate::desktop) fn reopen_terminal_at_startup(&mut self) {
        let settings = &self.session.profile.settings;
        if std::mem::replace(&mut self.terminal_ui.checked_startup, true)
            || !settings.reopen_terminal
            || self.session.profile.groups.panels.iter().any(|panel| {
                panel.class_name == TERMINAL && self.session.live.contains_key(&panel.id)
            })
        {
            return;
        }
        let default_launch = settings.recovery_shortcuts.is_empty()
            && (!settings.restore_groups
                || !self
                    .session
                    .profile
                    .restorable_panels(now_utc_ticks())
                    .any(|panel| {
                        panel.class_name == TERMINAL && !self.session.live.contains_key(&panel.id)
                    }));
        let roles = if settings.restore_groups {
            self.pending_terminal_layout_roles(None)
        } else {
            Ok(HashSet::new())
        };
        let result = roles.and_then(|roles| {
            if roles.is_empty() && !default_launch {
                return Ok(());
            }
            self.start_terminal_layout_recovery(roles, false)
        });
        if let Err(error) = result {
            self.terminal_error("RecoveryReport.TerminalFailed", &error);
        }
    }

    pub(super) fn start_terminal_layout_recovery(
        &mut self,
        roles: HashSet<String>,
        manual: bool,
    ) -> io::Result<()> {
        if let Some(active) = &mut self.terminal_ui.reopening {
            active.roles.extend(roles.iter().cloned());
            active.manual |= manual;
        } else if self.session.profile.groups.panels.iter().any(|panel| {
            panel.class_name == TERMINAL
                && self
                    .session
                    .live
                    .get(&panel.id)
                    .is_some_and(|handle| self.session.native_alive(*handle))
        }) {
            self.mark_terminal_layout_starting(&roles);
            return self.finish_terminal_layout_recovery(
                roles,
                manual,
                Ok(LayoutReopen::AlreadyRunning),
            );
        } else {
            let work = Work::start(self.window, None, reopen_if_missing)?;
            self.terminal_ui.reopening = Some(LayoutRecovery {
                roles: roles.clone(),
                work,
                manual,
            });
        }
        self.mark_terminal_layout_starting(&roles);
        Ok(())
    }

    pub(in crate::desktop) fn poll_terminal_ui(&mut self) {
        if let Some(result) = take_ready(&mut self.terminal_ui.operation) {
            let completed =
                result.and_then(|completion| self.finish_terminal_operation(completion));
            if let Err(error) = completed {
                self.terminal_error("Recovery.TerminalUnavailable", &error);
            }
        }
        let _ = take_ready(&mut self.terminal_ui.automatic);
        let reopened = self
            .terminal_ui
            .reopening
            .as_ref()
            .and_then(|recovery| recovery.work.ready());
        if let Some(result) = reopened
            && let Some(recovery) = self.terminal_ui.reopening.take()
            && let Err(error) =
                self.finish_terminal_layout_recovery(recovery.roles, recovery.manual, result)
        {
            self.terminal_error("RecoveryReport.TerminalFailed", &error);
        }
        let now = Instant::now();
        if self.terminal_ui.automatic.is_none()
            && self.terminal_ui.operation.is_none()
            && self.terminal_ui.next_scan.is_none_or(|next| now >= next)
        {
            self.terminal_ui.next_scan = Some(now + SCAN_INTERVAL);
            self.terminal_ui
                .last_capture
                .retain(|id, _| self.session.live.contains_key(id));
            let next = self
                .session
                .profile
                .groups
                .panels
                .iter()
                .find(|panel| {
                    panel.keep_terminal_history
                        && matches!(panel.class_name.as_str(), CLASSIC | TERMINAL)
                        && self.terminal_identity(panel).is_some()
                        && self
                            .terminal_ui
                            .last_capture
                            .get(&panel.id)
                            .is_none_or(|last| now.duration_since(*last) >= AUTO_INTERVAL)
                })
                .map(|panel| panel.id.clone());
            if let Some(id) = next {
                let _ = self.capture_terminal_history(&id, true);
            }
        }
    }

    fn start_terminal_operation(
        &mut self,
        panel: Option<String>,
        operation: impl FnOnce(&AtomicBool) -> io::Result<Completion> + Send + 'static,
    ) -> io::Result<()> {
        if self.terminal_ui.operation.is_none() {
            self.terminal_ui.operation = Some(Work::start(self.window, panel, operation)?);
        }
        Ok(())
    }

    fn finish_terminal_operation(&mut self, completion: Completion) -> io::Result<()> {
        match completion {
            Completion::Capture => {
                self.set_status(self.locale.get("Recovery.HistorySaved").to_owned())
            }
            Completion::History { caption, text } => {
                let title = format!(
                    "{} · {caption}",
                    self.locale.get("Recovery.TerminalHistory")
                );
                show_readonly_text(self.window, self.locale, &title, &text)?;
            }
            Completion::LayoutChoices(files) => {
                let reopen = self.session.profile.settings.reopen_terminal;
                if let Some((selection, requested_reopen)) =
                    edit_layout(self.window, self.locale, &files, reopen)?
                {
                    if let Some(file) = selection.and_then(|index| files.get(index)).cloned() {
                        self.start_terminal_operation(None, move |cancelled| {
                            check_cancelled(cancelled)?;
                            enable_terminal_layout(&file)?;
                            Ok(Completion::LayoutSaved(requested_reopen))
                        })?;
                    } else {
                        self.set_reopen_terminal(requested_reopen);
                    }
                }
            }
            Completion::LayoutSaved(reopen) => self.set_reopen_terminal(reopen),
            Completion::Targets {
                panel,
                identity,
                key,
                tabs,
            } => self.finish_terminal_mapping(&panel, identity, &key, tabs)?,
        }
        Ok(())
    }

    fn set_reopen_terminal(&mut self, reopen: bool) {
        if self.session.profile.settings.reopen_terminal != reopen {
            self.session.profile.settings.reopen_terminal = reopen;
            self.session.changed();
        }
    }

    fn finish_terminal_mapping(
        &mut self,
        id: &str,
        identity: TerminalIdentity,
        key: &str,
        tabs: Vec<String>,
    ) -> io::Result<()> {
        let panel = self
            .terminal_panel(id)
            .filter(|panel| {
                self.terminal_identity(panel) == Some(identity)
                    && panel.hook_sessions.iter().any(|session| session == key)
            })
            .ok_or_else(terminal_unavailable)?;
        let current = panel
            .terminal_targets
            .iter()
            .find(|target| target["Key"].as_str() == Some(key));
        let mut counts = HashMap::new();
        for title in &tabs {
            *counts.entry(title.as_str()).or_insert(0_u32) += 1;
        }
        let unique: Vec<_> = tabs
            .iter()
            .filter(|title| counts[title.as_str()] == 1 && valid_tab_title(title))
            .cloned()
            .collect();
        if unique.is_empty() {
            self.set_status(self.locale.get("Recovery.UniqueTabTitle").to_owned());
            return Ok(());
        }
        let selected = current
            .and_then(|value| value["Tab"].as_str())
            .and_then(|title| unique.iter().position(|tab| tab == title));
        let pane = current
            .and_then(|value| value["Pane"].as_u64())
            .filter(|value| *value <= 32)
            .unwrap_or_default() as usize;
        let Some((tab, pane)) =
            edit_mapping(self.window, self.locale, key, &unique, selected, pane)?
        else {
            return Ok(());
        };
        if self
            .terminal_panel(id)
            .and_then(|panel| self.terminal_identity(panel))
            != Some(identity)
        {
            return Err(terminal_unavailable());
        }
        let Some(panel) = self
            .session
            .profile
            .groups
            .panels
            .iter_mut()
            .find(|panel| panel.id == id)
        else {
            return Err(terminal_unavailable());
        };
        panel
            .terminal_targets
            .retain(|target| target["Key"].as_str() != Some(key));
        if panel.terminal_targets.len() >= 25 {
            let excess = panel.terminal_targets.len() - 24;
            panel.terminal_targets.drain(..excess);
        }
        panel
            .terminal_targets
            .push(json!({"Key": key, "Tab": unique[tab], "Pane": pane}));
        self.session.changed();
        Ok(())
    }

    fn choose_terminal_session(&self, anchor: HWND, id: &str, mapped: bool) -> Option<String> {
        let panel = self
            .terminal_panel(id)
            .filter(|panel| panel.class_name == TERMINAL)?;
        let choices: Vec<_> = panel
            .hook_sessions
            .iter()
            .filter_map(|key| {
                if !mapped {
                    return Some((key, key.to_owned()));
                }
                let target = panel
                    .terminal_targets
                    .iter()
                    .find(|target| target["Key"].as_str() == Some(key))?;
                let tab = target["Tab"].as_str()?;
                Some((key, format!("{tab} · {key}")))
            })
            .collect();
        let index = if choices.len() == 1 {
            Some(0)
        } else {
            popup(
                self.window,
                anchor,
                choices.iter().map(|(_, label)| (label.clone(), true)),
            )
        }?;
        choices.get(index).map(|(key, _)| (*key).clone())
    }

    fn terminal_panel(&self, id: &str) -> Option<&SavedPanel> {
        self.session
            .profile
            .groups
            .panels
            .iter()
            .find(|panel| panel.id == id && matches!(panel.class_name.as_str(), CLASSIC | TERMINAL))
    }

    fn terminal_identity(&self, panel: &SavedPanel) -> Option<TerminalIdentity> {
        let handle = *self.session.live.get(&panel.id)?;
        Some(TerminalIdentity {
            handle,
            pid: panel.process_id,
            ticks: u64::try_from(panel.process_start_ticks).ok()?,
        })
        .filter(|identity| {
            identity.pid != 0 && identity.ticks != 0 && self.session.host.is_alive(handle)
        })
    }

    fn capture_terminal_history(&mut self, id: &str, automatic: bool) -> io::Result<()> {
        let identity = self
            .terminal_panel(id)
            .and_then(|panel| self.terminal_identity(panel))
            .ok_or_else(terminal_unavailable)?;
        let path = history_path(self.session.path(), id).ok_or_else(terminal_unavailable)?;
        if self
            .terminal_ui
            .automatic
            .as_ref()
            .and_then(|work| work.panel.as_deref())
            == Some(id)
            && !automatic
        {
            self.terminal_ui.automatic.take();
        }
        let operation = move |cancelled: &AtomicBool| {
            let text = read_terminal_history(&identity.open()?)?;
            write_snapshot(&path, &text, cancelled)?;
            Ok(Completion::Capture)
        };
        self.terminal_ui
            .last_capture
            .insert(id.to_owned(), Instant::now());
        if automatic {
            self.terminal_ui.automatic =
                Some(Work::start(self.window, Some(id.to_owned()), operation)?);
            Ok(())
        } else {
            self.start_terminal_operation(Some(id.to_owned()), operation)
        }
    }

    fn toggle_terminal_history(&mut self, id: &str) -> io::Result<()> {
        let Some(panel) = self
            .session
            .profile
            .groups
            .panels
            .iter_mut()
            .find(|panel| panel.id == id)
        else {
            return Err(terminal_unavailable());
        };
        panel.keep_terminal_history = !panel.keep_terminal_history;
        let save = panel.keep_terminal_history;
        if !save
            && self
                .terminal_ui
                .automatic
                .as_ref()
                .and_then(|work| work.panel.as_deref())
                == Some(id)
        {
            self.terminal_ui.automatic.take();
        }
        self.session.changed();
        self.terminal_ui.last_capture.remove(id);
        if save {
            self.terminal_ui.next_scan = None;
            if self.terminal_ui.automatic.is_none() {
                self.capture_terminal_history(id, true)?;
            }
        }
        Ok(())
    }

    fn terminal_error(&mut self, key: &str, error: &io::Error) {
        self.set_status(format!("{} {error}", self.locale.get(key)));
    }
}

fn reopen_if_missing(cancelled: &AtomicBool) -> io::Result<LayoutReopen> {
    let terminal_is_visible = || -> io::Result<bool> {
        Ok(enumerate_windows(true)?
            .into_iter()
            .any(|candidate| candidate.class_name == TERMINAL))
    };
    if terminal_is_visible()? {
        return Ok(LayoutReopen::AlreadyRunning);
    }
    check_cancelled(cancelled)?;
    reopen_terminal_layout()?;
    let deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < deadline {
        check_cancelled(cancelled)?;
        if terminal_is_visible()? {
            break;
        }
        thread::sleep(Duration::from_millis(180));
    }
    Ok(LayoutReopen::Requested)
}

fn take_ready<T>(work: &mut Option<Work<T>>) -> Option<io::Result<T>> {
    let result = work.as_ref()?.ready()?;
    *work = None;
    Some(result)
}

fn valid_tab_title(title: &str) -> bool {
    !title.is_empty() && title.encode_utf16().count() <= 256 && !title.contains('\0')
}

fn history_path(profile: &Path, id: &str) -> Option<PathBuf> {
    (id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit())).then(|| {
        profile
            .join("terminal-history")
            .join(format!("{}.txt", id.to_ascii_lowercase()))
    })
}

fn has_history(profile: &Path, id: &str) -> bool {
    history_path(profile, id).is_some_and(|path| path.is_file())
}

fn read_snapshot(path: &Path) -> io::Result<String> {
    if let Some(directory) = path.parent() {
        check_history_directory(directory)?;
    }
    let info = fs::symlink_metadata(path)?;
    if !info.is_file() || info.file_attributes() & REPARSE_POINT != 0 || info.len() > HISTORY_LIMIT
    {
        return Err(terminal_unavailable());
    }
    let mut text = String::new();
    File::open(path)?
        .take(HISTORY_LIMIT + 1)
        .read_to_string(&mut text)?;
    if text.len() as u64 > HISTORY_LIMIT {
        return Err(terminal_unavailable());
    }
    Ok(text)
}

fn write_snapshot(path: &Path, text: &str, cancelled: &AtomicBool) -> io::Result<()> {
    check_cancelled(cancelled)?;
    if text.len() as u64 > HISTORY_LIMIT || text.trim().is_empty() {
        return Err(terminal_unavailable());
    }
    let directory = path.parent().ok_or_else(terminal_unavailable)?;
    fs::create_dir_all(directory)?;
    check_history_directory(directory)?;
    let temporary = directory.join(format!("{}.tmp", new_id()));
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&temporary)?;
    let result = (|| {
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        check_cancelled(cancelled)?;
        check_history_directory(directory)?;
        fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

fn check_history_directory(directory: &Path) -> io::Result<()> {
    let info = fs::symlink_metadata(directory)?;
    if !info.is_dir() || info.file_attributes() & REPARSE_POINT != 0 {
        return Err(terminal_unavailable());
    }
    Ok(())
}

fn check_cancelled(cancelled: &AtomicBool) -> io::Result<()> {
    if cancelled.load(Ordering::Acquire) {
        return Err(io::Error::from(ErrorKind::Interrupted));
    }
    Ok(())
}

fn terminal_unavailable() -> io::Error {
    io::Error::new(
        ErrorKind::NotFound,
        "The selected terminal or snapshot is unavailable.",
    )
}

const CHOICE: i32 = 201;
const SECONDARY: i32 = 202;
const CONFIRM_SETTINGS: i32 = 203;
const TEXT: i32 = 204;
const LABEL: u16 = u16::MAX;
const BUTTON: u16 = 0x0080;
const EDIT: u16 = 0x0081;
const STATIC: u16 = 0x0082;
const COMBO: u16 = 0x0085;

pub(super) fn show_readonly_text(
    owner: HWND,
    locale: Locale,
    title: &str,
    text: &str,
) -> io::Result<()> {
    let mut template = DialogTemplate::new(title, [464, 286]);
    template.item(
        EDIT,
        TEXT as u16,
        [10, 10, 444, 241],
        WS_BORDER
            | WS_TABSTOP
            | WS_VSCROLL
            | WS_HSCROLL
            | (ES_MULTILINE | ES_READONLY | ES_AUTOHSCROLL | ES_AUTOVSCROLL) as u32,
        "",
    );
    template.item(
        BUTTON,
        IDOK as u16,
        [392, 260, 62, 17],
        WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
        locale.get("BasicDialogs.Close"),
    );
    let text = wide(&text.replace("\r\n", "\n").replace('\n', "\r\n"));
    template
        .show(owner, &Editor::new(EditorKind::Text(&text)))
        .map(drop)
}

fn edit_layout(
    owner: HWND,
    locale: Locale,
    files: &[PathBuf],
    reopen: bool,
) -> io::Result<Option<(Option<usize>, bool)>> {
    let filenames: Vec<_> = files
        .iter()
        .map(|file| file.to_string_lossy().into_owned())
        .collect();
    let mut template = DialogTemplate::new(locale.get("Recovery.TerminalLayout"), [405, 151]);
    template.item(
        STATIC,
        LABEL,
        [10, 8, 385, 12],
        0,
        locale.get("Recovery.TerminalSettings"),
    );
    template.item(
        COMBO,
        CHOICE as u16,
        [10, 25, 385, 90],
        WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32,
        "",
    );
    template.item(
        BUTTON,
        CONFIRM_SETTINGS as u16,
        [10, 48, 385, 13],
        WS_TABSTOP | BS_AUTOCHECKBOX as u32,
        locale.get("Recovery.KeepTerminalLayout"),
    );
    template.item(
        BUTTON,
        SECONDARY as u16,
        [10, 67, 385, 13],
        WS_TABSTOP | BS_AUTOCHECKBOX as u32,
        locale.get("Recovery.ReopenTerminal"),
    );
    template.item(
        STATIC,
        LABEL,
        [10, 86, 385, 28],
        0,
        locale.get(if files.is_empty() {
            "Recovery.TerminalSettingsUnavailable"
        } else {
            "Recovery.TerminalLayoutHelp"
        }),
    );
    template.buttons(locale, [263, 123]);
    let result = template.show(
        owner,
        &Editor::new(EditorKind::Layout {
            files: &filenames,
            reopen,
        }),
    )?;
    Ok(match result {
        Some(Answer::Layout { settings, reopen }) => Some((settings, reopen)),
        _ => None,
    })
}

fn edit_mapping(
    owner: HWND,
    locale: Locale,
    key: &str,
    tabs: &[String],
    selected: Option<usize>,
    pane: usize,
) -> io::Result<Option<(usize, usize)>> {
    let mut template = DialogTemplate::new(locale.get("Recovery.TerminalTarget"), [380, 172]);
    template.item(STATIC, LABEL, [10, 7, 360, 20], 0, key);
    template.item(
        STATIC,
        LABEL,
        [10, 31, 360, 12],
        0,
        locale.get("WorkspaceSession.TabName"),
    );
    template.item(
        COMBO,
        CHOICE as u16,
        [10, 47, 360, 115],
        WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32,
        "",
    );
    template.item(
        STATIC,
        LABEL,
        [10, 70, 360, 12],
        0,
        locale.get("Recovery.PaneNumber"),
    );
    template.item(
        COMBO,
        SECONDARY as u16,
        [10, 86, 86, 115],
        WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32,
        "",
    );
    template.item(
        STATIC,
        LABEL,
        [10, 112, 360, 25],
        0,
        locale.get("Recovery.PaneNumberHelp"),
    );
    template.buttons(locale, [238, 145]);
    let result = template.show(
        owner,
        &Editor::new(EditorKind::Mapping {
            tabs,
            selected,
            pane,
        }),
    )?;
    Ok(match result {
        Some(Answer::Mapping { tab, pane }) => Some((tab, pane)),
        _ => None,
    })
}

struct DialogTemplate(Vec<u16>);

impl DialogTemplate {
    fn new(title: &str, [width, height]: [u16; 2]) -> Self {
        let style =
            WS_POPUP | WS_CAPTION | WS_SYSMENU | (DS_SETFONT | DS_MODALFRAME | DS_CENTER) as u32;
        let mut words = Vec::new();
        push_dword(&mut words, style);
        push_dword(&mut words, 0);
        words.extend([0, 0, 0, width, height, 0, 0]);
        words.extend(wide(title));
        words.push(9);
        words.extend(wide("Segoe UI"));
        Self(words)
    }

    fn item(&mut self, class: u16, id: u16, rect: [u16; 4], style: u32, label: &str) {
        let words = &mut self.0;
        words[4] += 1;
        if !words.len().is_multiple_of(2) {
            words.push(0);
        }
        push_dword(words, WS_CHILD | WS_VISIBLE | style);
        push_dword(words, 0);
        words.extend(rect);
        words.extend([id, u16::MAX, class]);
        words.extend(wide(label));
        words.push(0);
    }

    fn buttons(&mut self, locale: Locale, [x, y]: [u16; 2]) {
        self.item(
            BUTTON,
            IDOK as u16,
            [x, y, 62, 17],
            WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
            locale.get("BackgroundWindow.Save"),
        );
        self.item(
            BUTTON,
            IDCANCEL as u16,
            [x + 70, y, 62, 17],
            WS_TABSTOP | BS_PUSHBUTTON as u32,
            locale.get("EditorWindow.Cancel"),
        );
    }

    fn show(mut self, owner: HWND, editor: &Editor<'_>) -> io::Result<Option<Answer>> {
        if !self.0.len().is_multiple_of(2) {
            self.0.push(0);
        }
        let aligned: Vec<u32> = self
            .0
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u32::from(pair[0]) | (u32::from(pair[1]) << 16))
            .collect();
        // SAFETY: this synchronous dialog owns its controls. The aligned template and editor
        // outlive every callback. Owner HWND belongs to the caller's UI thread.
        let result = unsafe {
            DialogBoxIndirectParamW(
                GetModuleHandleW(null()),
                aligned.as_ptr().cast(),
                owner,
                Some(editor_proc),
                (editor as *const Editor<'_>) as LPARAM,
            )
        };
        if result == -1 {
            Err(io::Error::last_os_error())
        } else {
            Ok(editor.answer.take())
        }
    }
}

fn push_dword(words: &mut Vec<u16>, value: u32) {
    words.extend([value as u16, (value >> 16) as u16]);
}

enum EditorKind<'a> {
    Text(&'a [u16]),
    Layout {
        files: &'a [String],
        reopen: bool,
    },
    Mapping {
        tabs: &'a [String],
        selected: Option<usize>,
        pane: usize,
    },
}

enum Answer {
    Layout {
        settings: Option<usize>,
        reopen: bool,
    },
    Mapping {
        tab: usize,
        pane: usize,
    },
}

struct Editor<'a> {
    kind: EditorKind<'a>,
    answer: RefCell<Option<Answer>>,
}

impl<'a> Editor<'a> {
    fn new(kind: EditorKind<'a>) -> Self {
        Self {
            kind,
            answer: RefCell::new(None),
        }
    }

    fn prepare(&self, dialog: HWND) {
        // SAFETY: this is WM_INITDIALOG. Each handle is a native control created from the
        // active template and all strings live until the native call returns.
        unsafe {
            match self.kind {
                EditorKind::Text(text) => {
                    let control = GetDlgItem(dialog, TEXT);
                    SendMessageW(control, EM_SETLIMITTEXT, 0x7fff_fffe, 0);
                    SetDlgItemTextW(dialog, TEXT, text.as_ptr());
                    SetFocus(control);
                }
                EditorKind::Layout { files, reopen } => {
                    fill_choice(dialog, CHOICE, files.iter().map(String::as_str), None);
                    CheckDlgButton(dialog, SECONDARY, if reopen { BST_CHECKED } else { 0 });
                    EnableWindow(
                        GetDlgItem(dialog, CONFIRM_SETTINGS),
                        i32::from(!files.is_empty()),
                    );
                    EnableWindow(GetDlgItem(dialog, CHOICE), i32::from(!files.is_empty()));
                    SetFocus(GetDlgItem(
                        dialog,
                        if files.is_empty() { SECONDARY } else { CHOICE },
                    ));
                }
                EditorKind::Mapping {
                    tabs,
                    selected,
                    pane,
                } => {
                    fill_choice(dialog, CHOICE, tabs.iter().map(String::as_str), selected);
                    let numbers: Vec<_> = (0..=32).map(|number| number.to_string()).collect();
                    fill_choice(
                        dialog,
                        SECONDARY,
                        numbers.iter().map(String::as_str),
                        Some(pane),
                    );
                    SetFocus(GetDlgItem(dialog, CHOICE));
                }
            }
        }
        self.enable_save(dialog);
    }

    fn selection(&self, dialog: HWND) -> Option<Answer> {
        match self.kind {
            EditorKind::Text(_) => None,
            EditorKind::Layout { files, .. } => {
                let settings = if checked(dialog, CONFIRM_SETTINGS) {
                    Some(choice(dialog, CHOICE).filter(|index| *index < files.len())?)
                } else {
                    None
                };
                Some(Answer::Layout {
                    settings,
                    reopen: checked(dialog, SECONDARY),
                })
            }
            EditorKind::Mapping { tabs, .. } => Some(Answer::Mapping {
                tab: choice(dialog, CHOICE).filter(|tab| *tab < tabs.len())?,
                pane: choice(dialog, SECONDARY).filter(|pane| *pane <= 32)?,
            }),
        }
    }

    fn enable_save(&self, dialog: HWND) {
        let enabled = matches!(self.kind, EditorKind::Text(_)) || self.selection(dialog).is_some();
        // SAFETY: IDOK is a control of our still live dialog.
        unsafe { EnableWindow(GetDlgItem(dialog, IDOK), i32::from(enabled)) };
    }
}

fn fill_choice<'a>(
    dialog: HWND,
    id: i32,
    choices: impl IntoIterator<Item = &'a str>,
    selected: Option<usize>,
) {
    for label in choices {
        let label = wide(label);
        // SAFETY: The combo box owns a copy of the value. The UTF-16 string is terminated
        // and its buffer lives until the synchronous message returns.
        unsafe { SendDlgItemMessageW(dialog, id, CB_ADDSTRING, 0, label.as_ptr() as LPARAM) };
    }
    if let Some(selected) = selected {
        // SAFETY: selection uses only a scalar index in the current dialog's control.
        unsafe { SendDlgItemMessageW(dialog, id, CB_SETCURSEL, selected, 0) };
    }
}

fn choice(dialog: HWND, id: i32) -> Option<usize> {
    // SAFETY: reads the index from our dialog's combo box. CB_ERR is negative.
    usize::try_from(unsafe { SendDlgItemMessageW(dialog, id, CB_GETCURSEL, 0, 0) }).ok()
}

fn checked(dialog: HWND, id: i32) -> bool {
    // SAFETY: this is a read of one checkbox in the current dialog.
    unsafe { IsDlgButtonChecked(dialog, id) == BST_CHECKED }
}

unsafe extern "system" fn editor_proc(
    dialog: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> isize {
    // SAFETY: the editor is kept alive on the creating thread throughout the synchronous
    // modal call. Native messages read or set its pointer only in this dialog.
    unsafe {
        match message {
            WM_INITDIALOG => {
                let editor = &*(lparam as *const Editor<'_>);
                SetWindowLongPtrW(dialog, GWLP_USERDATA, lparam);
                editor.prepare(dialog);
                0
            }
            WM_COMMAND => {
                let editor = GetWindowLongPtrW(dialog, GWLP_USERDATA) as *const Editor<'_>;
                let Some(editor) = editor.as_ref() else {
                    return 0;
                };
                match (wparam & 0xFFFF) as i32 {
                    IDOK => {
                        let answer = editor.selection(dialog);
                        let confirmed =
                            answer.is_some() || matches!(editor.kind, EditorKind::Text(_));
                        editor.answer.replace(answer);
                        if confirmed {
                            EndDialog(dialog, 1);
                        }
                    }
                    IDCANCEL => {
                        EndDialog(dialog, 0);
                    }
                    _ => editor.enable_save(dialog),
                }
                1
            }
            WM_CLOSE => {
                EndDialog(dialog, 0);
                1
            }
            _ => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_text_viewer_exposes_full_readonly_unicode_and_selection() {
        use windows_sys::Win32::UI::Controls::{EM_GETSEL, EM_SETSEL};

        let title = format!("WindowDock editor test {}", new_id());
        let text = "Terminal résumé 窗口\r\nAnother line\r\n".repeat(1_250);
        let content = text.clone();
        let capacity = text.encode_utf16().count() + 1;
        let label = wide(&title);
        let viewer = thread::spawn(move || {
            show_readonly_text(std::ptr::null_mut(), Locale::default(), &title, &content)
        });
        let deadline = Instant::now() + Duration::from_secs(3);
        let (dialog, control) = loop {
            // SAFETY: this test title is unique and the buffer stays live for the query.
            let ready = unsafe {
                let window = FindWindowW(null(), label.as_ptr());
                let mut pid = 0;
                if window.is_null()
                    || IsWindowVisible(window) == 0
                    || GetWindowThreadProcessId(window, &mut pid) == 0
                    || pid != std::process::id()
                {
                    None
                } else {
                    let control = GetDlgItem(window, TEXT);
                    (!control.is_null()).then_some((window, control))
                }
            };
            if let Some(ready) = ready {
                break ready;
            }
            assert!(
                Instant::now() < deadline && !viewer.is_finished(),
                "the fixture viewer did not open"
            );
            thread::sleep(Duration::from_millis(10));
        };

        let observed = {
            let mut actual = vec![0_u16; capacity];
            let mut start = 0_u32;
            let mut end = 0_u32;
            // SAFETY: all synchronous messages target the native text control we own. Buffers
            // and selection pointers stay live through the call, without changing the clipboard.
            let (length, style) = unsafe {
                SendMessageW(control, EM_SETSEL, 0, 8);
                SendMessageW(
                    control,
                    EM_GETSEL,
                    (&raw mut start) as WPARAM,
                    (&raw mut end) as LPARAM,
                );
                (
                    GetWindowTextW(control, actual.as_mut_ptr(), actual.len() as i32),
                    GetWindowLongW(control, GWL_STYLE),
                )
            };
            (
                String::from_utf16_lossy(&actual[..length.max(0) as usize]),
                style,
                start,
                end,
            )
        };
        // SAFETY: close only the exact fixture dialog after retrieving the assertions' data.
        unsafe { PostMessageW(dialog, WM_CLOSE, 0, 0) };
        viewer.join().unwrap().unwrap();
        let (actual, style, start, end) = observed;
        assert_eq!(actual, text);
        assert_ne!(style & ES_READONLY, 0);
        assert_eq!((start, end), (0, 8));
    }

    #[test]
    fn terminal_snapshot_is_compatible_and_cancelled_writes_keep_prior_text() {
        let folder = std::env::temp_dir().join(format!("windowdock-terminal-history-{}", new_id()));
        let known = "881A61DB4C972403E511D862E4B97094";
        let path = history_path(&folder, known).unwrap();
        assert!(path.ends_with("terminal-history/881a61db4c972403e511d862e4b97094.txt"));
        assert!(history_path(&folder, "../other-data").is_none());
        let active = AtomicBool::new(false);
        write_snapshot(&path, "révision 窗口", &active).unwrap();
        assert!(has_history(&folder, known));
        let cancelled = AtomicBool::new(true);
        assert_eq!(
            write_snapshot(&path, "discarded", &cancelled)
                .unwrap_err()
                .kind(),
            ErrorKind::Interrupted
        );
        assert_eq!(read_snapshot(&path).unwrap(), "révision 窗口");
        write_snapshot(&path, "next", &active).unwrap();
        assert_eq!(read_snapshot(&path).unwrap(), "next");
        fs::remove_file(&path).unwrap();
        fs::remove_dir(path.parent().unwrap()).unwrap();
        fs::remove_dir(folder).unwrap();
    }
}
