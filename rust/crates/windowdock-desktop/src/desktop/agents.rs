mod diagnostics;

pub(super) use diagnostics::{HookTest, TestMode, TestState, same_project};

use std::{
    io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use windowdock_agent::{
    ActivityTracker, AgentSignal, HookProcess, Inbox, InboxContext, InboxEntry, InboxMode, Outbox,
    OutboxItem, PanelIdentity, PipeServer, SavedAgentSession, Status, WindowIdentity,
    current_ticks, resolve_inbox_panel, resolve_panel,
};
use windowdock_profile::SavedPanel;
use windows_sys::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{PostMessageW, WM_APP},
};

use crate::agent_cli::install_dir;

use super::session::Session;

pub(super) const AGENT_EVENTS: u32 = WM_APP + 1;
const MAX_HOOK_SESSIONS: usize = 32;
const MAX_SAVED_CONVERSATIONS: usize = 32;
const RECEIVE_INTERVAL: Duration = Duration::from_millis(100);
const OUTBOX_INTERVAL: Duration = Duration::from_secs(3);

enum Request {
    Live {
        signal: AgentSignal,
        expires: Instant,
        reply: mpsc::SyncSender<bool>,
    },
    Replay {
        items: Vec<OutboxItem>,
        reply: mpsc::SyncSender<bool>,
    },
}

pub(super) struct Agents {
    pub inbox: Inbox,
    pub activity: ActivityTracker,
    pub activity_version: u64,
    pub hook_test: Option<HookTest>,
    worker: AgentWorker,
}

impl Agents {
    pub fn start(window: HWND, profile: &Path) -> io::Result<Self> {
        let inbox = Inbox::open(profile, current_ticks())?;
        Ok(Self {
            worker: AgentWorker::start(window, profile)?,
            inbox,
            activity: ActivityTracker::default(),
            activity_version: 0,
            hook_test: None,
        })
    }

    pub fn drain(
        &mut self,
        session: &mut Session,
        remember_conversation: impl Fn(&str) -> bool,
    ) -> Vec<InboxEntry> {
        let mut notifications = Vec::new();
        let mut acknowledgements = Vec::new();
        for _ in 0..16 {
            let Ok(request) = self.worker.requests.try_recv() else {
                break;
            };
            let now = current_ticks();
            match request {
                Request::Live {
                    signal,
                    expires,
                    reply,
                } => {
                    if Instant::now() >= expires {
                        continue;
                    }
                    if signal.test_id.is_some() {
                        let _ = reply.try_send(self.observe_probe(session, &signal));
                    } else {
                        let (accepted, notification) =
                            self.observe(session, signal, now, &remember_conversation);
                        acknowledgements.push((reply, accepted));
                        notifications.extend(notification);
                    }
                }
                Request::Replay { items, reply } => {
                    self.record_replay(session, &items, now);
                    acknowledgements.push((reply, true));
                }
            }
        }
        // All durable events in this batch share a single write. Closing an unanswered
        // channel after a failed write tells the callback to use its outbox.
        if !acknowledgements.is_empty() && self.flush() {
            for (reply, accepted) in acknowledgements {
                let _ = reply.try_send(accepted);
            }
        }
        if let Some(test) = &mut self.hook_test {
            test.poll_timeout();
        }
        notifications
    }

    fn observe_probe(&mut self, session: &Session, signal: &AgentSignal) -> bool {
        self.hook_test.as_mut().is_some_and(|test| {
            test.receive_probe(signal, || {
                let panels = identities(session);
                resolve_panel(signal, &panels, |panel| {
                    unique_process_window(session, &panels, panel)
                })
                .map(|panel| diagnostics::target(panel, signal))
            })
        })
    }

    fn observe(
        &mut self,
        session: &mut Session,
        signal: AgentSignal,
        now: i64,
        remember_conversation: impl Fn(&str) -> bool,
    ) -> (bool, Option<InboxEntry>) {
        let identity = identities(session);
        let outcome = self.activity.observe(
            signal.clone(),
            &identity,
            |panel| unique_process_window(session, &identity, panel),
            &mut self.inbox,
            now,
        );
        if let Some(test) = &mut self.hook_test {
            test.receive_live(
                &signal,
                identity
                    .iter()
                    .find(|panel| outcome.panel_id.as_deref() == Some(panel.id) && panel.live),
            );
        }
        if outcome.changed {
            self.activity_version = self.activity_version.wrapping_add(1);
            if let Some(id) = &outcome.panel_id {
                store_binding(session, id, &signal, remember_conversation(id));
            }
        }
        let notification = outcome
            .inbox_id
            .as_ref()
            .and_then(|id| self.inbox.recent(now).find(|entry| &entry.id == id))
            .cloned();
        (outcome.acknowledged, notification)
    }

    fn record_replay(&mut self, session: &Session, items: &[OutboxItem], now: i64) {
        let identities = identities(session);
        for item in items {
            let Some(key) = &item.signal.session_key else {
                continue;
            };
            let mut matching = identities
                .iter()
                .filter(|panel| panel.live && panel.hook_sessions.contains(key));
            let panel = matching.next().filter(|_| matching.next().is_none());
            let context = InboxContext {
                directory_hint: item.directory.as_ref(),
                ..panel.map_or_else(InboxContext::default, |panel| panel.inbox)
            };
            self.inbox
                .record(key, &item.signal, context, now, InboxMode::Replay);
        }
    }

    pub fn route(&self, session: &Session, entry: &InboxEntry) -> Option<String> {
        let identities = identities(session);
        resolve_inbox_panel(entry, &identities, |_| true).map(|panel| panel.id.to_owned())
    }

    pub fn bind(&mut self, session: &mut Session, key: &str, panel_id: &str) -> bool {
        if !session.live.contains_key(panel_id) {
            return false;
        }
        for panel in &mut session.profile.groups.panels {
            panel.hook_sessions.retain(|bound| bound != key);
        }
        let Some(panel) = session
            .profile
            .groups
            .panels
            .iter_mut()
            .find(|panel| panel.id == panel_id)
        else {
            return false;
        };
        remember_key(panel, key);
        self.activity.bind(key, panel_id);
        session.changed();
        true
    }

    pub fn flush(&mut self) -> bool {
        if let Err(error) = self.inbox.flush() {
            eprintln!("WindowDock inbox: {error}");
            return false;
        }
        true
    }

    pub fn prune_closed(&mut self, session: &Session) {
        let lost: Vec<_> = self
            .activity
            .activities()
            .into_iter()
            .filter_map(|activity| activity.panel_id.as_ref())
            .filter(|id| !session.live.contains_key(*id))
            .cloned()
            .collect();
        for id in lost {
            self.activity.detach_panel(&id);
        }
    }
}

pub(super) fn identities(session: &Session) -> Vec<PanelIdentity<'_>> {
    session
        .profile
        .groups
        .panels
        .iter()
        .filter_map(|panel| {
            let &handle = session.live.get(&panel.id)?;
            let process = i32::try_from(panel.process_id).ok().map(|id| HookProcess {
                id,
                start_ticks: panel.process_start_ticks,
            });
            Some(PanelIdentity {
                id: &panel.id,
                window: WindowIdentity {
                    handle: panel.handle,
                    process,
                },
                live: session.native_alive(handle),
                agent_id: panel.agent_id.as_deref(),
                hook_sessions: &panel.hook_sessions,
                inbox: InboxContext {
                    panel_id: Some(&panel.id),
                    panel_label: Some(if panel.alias.is_empty() {
                        &panel.title
                    } else {
                        &panel.alias
                    }),
                    panel_directory: panel.project_directory.as_deref(),
                    project_id: panel.project_id.as_deref(),
                    ..InboxContext::default()
                },
            })
        })
        .collect()
}

pub(super) fn unique_process_window(
    session: &Session,
    identities: &[PanelIdentity<'_>],
    candidate: &PanelIdentity<'_>,
) -> bool {
    let Some(process) = candidate.window.process else {
        return false;
    };
    identities
        .iter()
        .filter(|panel| panel.live && panel.window.process == Some(process))
        .count()
        == 1
        && session
            .catalog_including_minimized(true)
            .is_ok_and(|windows| {
                !windows.iter().any(|window| {
                    window.process_id == process.id as u32
                        && (window.process_start_ticks == 0
                            || window.process_start_ticks as i64 == process.start_ticks)
                })
            })
}

pub(super) fn store_binding(session: &mut Session, id: &str, signal: &AgentSignal, remember: bool) {
    let remember = remember && session.profile.settings.remember_agent_sessions;
    let Some(panel) = session
        .profile
        .groups
        .panels
        .iter_mut()
        .find(|panel| panel.id == id)
    else {
        return;
    };
    let mut changed = false;
    if let Some(key) = &signal.session_key {
        changed |= remember_key(panel, key);
    }
    if let Some(directory) = signal
        .directory
        .as_ref()
        .filter(|directory| !directory.trim().is_empty())
        && panel.project_directory.as_ref() != Some(directory)
    {
        panel.project_directory = Some(directory.clone());
        changed = true;
    }
    if remember
        && let Some(saved) = SavedAgentSession::from_signal(signal)
        && let Ok(value) = serde_json::to_value(&saved)
        && !panel.agent_sessions.contains(&value)
    {
        panel
            .agent_sessions
            .retain(|entry| entry["Key"].as_str() != Some(&saved.key));
        panel.agent_sessions.push(value);
        if panel.agent_sessions.len() > MAX_SAVED_CONVERSATIONS {
            panel
                .agent_sessions
                .drain(..panel.agent_sessions.len() - MAX_SAVED_CONVERSATIONS);
        }
        changed = true;
    }
    if changed {
        session.changed();
    }
}

fn remember_key(panel: &mut SavedPanel, key: &str) -> bool {
    if panel.hook_sessions.iter().any(|old| old == key) {
        return false;
    }
    panel.hook_sessions.push(key.to_owned());
    if panel.hook_sessions.len() > MAX_HOOK_SESSIONS {
        panel
            .hook_sessions
            .drain(..panel.hook_sessions.len() - MAX_HOOK_SESSIONS);
    }
    true
}

struct AgentWorker {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    requests: mpsc::Receiver<Request>,
}

impl AgentWorker {
    fn start(window: HWND, profile: &Path) -> io::Result<Self> {
        let (ready, wait) = mpsc::sync_channel(1);
        let (send, requests) = mpsc::sync_channel(64);
        let stop = Arc::new(AtomicBool::new(false));
        let receiver_stop = stop.clone();
        let window = window as isize;
        let profile = profile.to_path_buf();
        let thread = thread::Builder::new()
            .name("windowdock-agent-outbox".into())
            .spawn(move || {
                receive_events(window, profile, ready, send, receiver_stop);
            })?;
        let worker = Self {
            stop,
            thread: Some(thread),
            requests,
        };
        wait.recv_timeout(Duration::from_secs(2))
            .map_err(io::Error::other)??;
        Ok(worker)
    }
}

impl Drop for AgentWorker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        while self.requests.try_recv().is_ok() {}
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn receive_events(
    window: isize,
    profile: PathBuf,
    ready: mpsc::SyncSender<io::Result<()>>,
    send: mpsc::SyncSender<Request>,
    stop: Arc<AtomicBool>,
) {
    let opened = install_dir().and_then(|install| PipeServer::bind_parallel(&install, &profile));
    let servers = match opened {
        Ok(servers) => servers,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    let stop = stop.as_ref();
    let send = &send;
    thread::scope(|scope| {
        for (index, server) in servers.into_iter().enumerate() {
            let worker = thread::Builder::new()
                .name(format!("windowdock-agent-pipe-{}", index + 1))
                .spawn_scoped(scope, move || receive_live(window, server, send, stop));
            if let Err(error) = worker {
                stop.store(true, Ordering::Release);
                let _ = ready.send(Err(error));
                return;
            }
        }
        if ready.send(Ok(())).is_err() {
            stop.store(true, Ordering::Release);
            return;
        }
        replay_outbox(window, &profile, send, stop);
    });
}

fn replay_outbox(
    window: isize,
    profile: &Path,
    send: &mpsc::SyncSender<Request>,
    stop: &AtomicBool,
) {
    let outbox = Outbox::open(profile).ok();
    let mut poll_at = Instant::now();
    let mut replay: Option<(Vec<OutboxItem>, mpsc::Receiver<bool>)> = None;
    while !stop.load(Ordering::Acquire) {
        if let Some((items, response)) = replay.take() {
            match response.try_recv() {
                Ok(true) => {
                    if let Some(outbox) = &outbox {
                        let _ = outbox.acknowledge(&items);
                    }
                }
                Err(mpsc::TryRecvError::Empty) => replay = Some((items, response)),
                _ => {}
            }
        }
        if replay.is_none() && Instant::now() >= poll_at {
            poll_at = Instant::now() + OUTBOX_INTERVAL;
            if let Some(items) = outbox
                .as_ref()
                .and_then(|queue| queue.read(current_ticks()).ok())
                .filter(|items| !items.is_empty())
            {
                let (reply, response) = mpsc::sync_channel(1);
                if enqueue(
                    window,
                    send,
                    Request::Replay {
                        items: items.clone(),
                        reply,
                    },
                ) {
                    replay = Some((items, response));
                }
            }
        }
        thread::sleep(RECEIVE_INTERVAL);
    }
}

fn receive_live(
    window: isize,
    mut server: PipeServer,
    send: &mpsc::SyncSender<Request>,
    stop: &AtomicBool,
) {
    while !stop.load(Ordering::Acquire) {
        match server.receive(RECEIVE_INTERVAL) {
            Ok(Some(mut connection)) => {
                let signal = connection.take_signal();
                let (reply, response) = mpsc::sync_channel(1);
                let expires = Instant::now() + Duration::from_millis(950);
                let queued = enqueue(
                    window,
                    send,
                    Request::Live {
                        signal,
                        expires,
                        reply,
                    },
                );
                // A disconnected pipe tells the callback to use its outbox. A negative ACK
                // is reserved for processed events without a valid live destination.
                if queued && let Some(accepted) = wait_reply(response, expires, stop) {
                    let _ = connection.respond(accepted);
                }
            }
            Ok(None) => {}
            Err(error) => {
                if error.kind() != io::ErrorKind::TimedOut {
                    thread::sleep(RECEIVE_INTERVAL);
                }
            }
        }
    }
}

fn wait_reply(reply: mpsc::Receiver<bool>, expires: Instant, stop: &AtomicBool) -> Option<bool> {
    while !stop.load(Ordering::Acquire) && Instant::now() < expires {
        match reply.recv_timeout(Duration::from_millis(20)) {
            Ok(value) => return Some(value),
            Err(mpsc::RecvTimeoutError::Disconnected) => return None,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
    None
}

fn enqueue(window: isize, sender: &mpsc::SyncSender<Request>, request: Request) -> bool {
    if sender.try_send(request).is_err() {
        return false;
    }
    // SAFETY: The worker sends a scalar notification only. It stops before the host HWND is destroyed.
    unsafe {
        PostMessageW(window as HWND, AGENT_EVENTS, 0, 0);
    }
    true
}

pub(super) fn status_key(status: Status) -> &'static str {
    match status {
        Status::Working => "RuntimePanel.Working",
        Status::Waiting => "RuntimePanel.NeedsInput",
        Status::Done => "RuntimePanel.Done",
        Status::Error => "RuntimePanel.Error",
        Status::Clear | Status::Probe => "",
    }
}
