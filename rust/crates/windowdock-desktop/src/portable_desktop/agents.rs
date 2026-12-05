use std::{
    io,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use eframe::egui;
use windowdock_agent::{
    ActivityTracker, AgentRequest, AgentServer, AgentSignal, Inbox, InboxContext, InboxMode,
    Outbox, PanelIdentity, Provider, Status, TestStep, WindowIdentity, current_ticks,
    process_identity, resolve_inbox_panel,
};
use windowdock_l10n::Locale;

use super::{accessibility, workspace::Session};

pub(super) struct Agents {
    incoming: mpsc::Receiver<AgentRequest>,
    stop: Arc<AtomicBool>,
    workers: Vec<thread::JoinHandle<()>>,
    pub activity: ActivityTracker,
    pub generation: u64,
    inbox: Inbox,
    probe: Option<Probe>,
}

struct Probe {
    id: String,
    provider: Provider,
    directory: String,
    deadline: Instant,
    received: bool,
}

impl Agents {
    pub fn start(
        servers: Vec<AgentServer>,
        profile: &Path,
        context: egui::Context,
    ) -> io::Result<Self> {
        let (send, incoming) = mpsc::sync_channel(64);
        let stop = Arc::new(AtomicBool::new(false));
        let now = current_ticks();
        let mut inbox = Inbox::open(profile, now)?;
        let outbox = Outbox::open(profile)?;
        let queued = outbox.read(now)?;
        for item in &queued {
            if let Some(key) = &item.signal.session_key {
                let context = InboxContext {
                    directory_hint: item.directory.as_ref(),
                    ..InboxContext::default()
                };
                inbox.record(key, &item.signal, context, now, InboxMode::Replay);
            }
        }
        inbox.flush()?;
        outbox.acknowledge(&queued)?;
        let mut agents = Self {
            incoming,
            stop,
            workers: Vec::new(),
            activity: ActivityTracker::default(),
            generation: 0,
            inbox,
            probe: None,
        };
        for mut server in servers {
            let send = send.clone();
            let context = context.clone();
            let stop = Arc::clone(&agents.stop);
            agents.workers.push(
                thread::Builder::new()
                    .name("windowdock-agent".into())
                    .spawn(move || {
                        while !stop.load(Ordering::Acquire) {
                            match server.receive(Duration::from_millis(100)) {
                                Ok(Some(request)) => match send.try_send(request) {
                                    Ok(()) => context.request_repaint(),
                                    // EOF asks the hook to spool the event for a later retry.
                                    Err(mpsc::TrySendError::Full(_)) => {}
                                    Err(mpsc::TrySendError::Disconnected(_)) => break,
                                },
                                Ok(None) => {}
                                Err(_) => thread::sleep(Duration::from_millis(100)),
                            }
                        }
                    })?,
            );
        }
        Ok(agents)
    }

    pub fn poll(&mut self, session: &Session) -> io::Result<bool> {
        let pending: Vec<_> = (0..32)
            .map_while(|_| self.incoming.try_recv().ok())
            .collect();
        if pending.is_empty() {
            return Ok(false);
        }
        let batch_full = pending.len() == 32;
        let mut requests = Vec::with_capacity(pending.len());
        let panels = panel_identities(session);
        let now = current_ticks();
        for mut request in pending {
            let signal = request.take_signal();
            if signal.test_id.is_some() {
                let accepted = self.observe_probe(signal);
                let _ = request.respond(accepted);
                continue;
            }
            let retained = signal.status.goes_in_inbox() && signal.session_key.is_some();
            let observed = self.activity.observe(
                signal,
                &panels,
                |panel| {
                    let Some(process) = panel.window.process else {
                        return false;
                    };
                    session
                        .available
                        .iter()
                        .filter(|window| window.process_id == u32::try_from(process.id).ok())
                        .count()
                        <= 1
                },
                &mut self.inbox,
                now,
            );
            requests.push((request, observed.acknowledged || retained));
        }
        self.generation = self.generation.wrapping_add(1);
        self.inbox.flush()?;
        for (request, accepted) in requests {
            let _ = request.respond(accepted);
        }
        Ok(batch_full)
    }

    fn observe_probe(&mut self, signal: AgentSignal) -> bool {
        let (Some(id), Some(provider), Some(directory), Some(step)) = (
            signal.test_id,
            signal.provider,
            signal.directory,
            signal.test_step,
        ) else {
            return false;
        };
        let now = Instant::now();
        if self
            .probe
            .as_ref()
            .is_some_and(|probe| probe.deadline <= now)
        {
            self.probe = None;
        }
        if step == TestStep::Started && self.probe.is_none() {
            self.probe = Some(Probe {
                id,
                provider,
                directory,
                deadline: now + Duration::from_secs(15),
                received: false,
            });
            return true;
        }
        let Some(probe) = self.probe.as_mut().filter(|probe| {
            probe.id == id && probe.provider == provider && probe.directory == directory
        }) else {
            return false;
        };
        match step {
            TestStep::Started => false,
            TestStep::Callback => {
                probe.received = true;
                true
            }
            TestStep::Failed | TestStep::Finished => {
                let received = probe.received;
                self.probe = None;
                step == TestStep::Failed || received
            }
        }
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        locale: Locale,
        session: &mut Session,
    ) -> io::Result<()> {
        let now = current_ticks();
        let entries: Vec<_> = self.inbox.recent(now).cloned().collect();
        let mut outcome = Ok(());
        if entries.is_empty() {
            ui.weak(locale.get("Workflow.NoAgentActivity"));
        }
        for entry in &entries {
            ui.push_id(&entry.id, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(status_text(locale, entry.status));
                    let target = entry
                        .panel_label
                        .as_deref()
                        .or(entry.project_label.as_deref());
                    if let Some(label) = target {
                        ui.label(label);
                    }
                    if let Some(provider) = entry.provider {
                        ui.weak(provider.as_str());
                    }
                    let label = locale.get("Workflow.Open");
                    let open = ui.button(label);
                    if let Some(target) = target {
                        accessibility::action_name(&open, label, target);
                    }
                    if open.clicked() {
                        let panels = panel_identities(session);
                        let panel = resolve_inbox_panel(entry, &panels, |panel| panel.live)
                            .map(|panel| panel.id.to_owned());
                        if let Some(panel) = panel {
                            let focused = session.focus(&panel);
                            self.inbox.confirm_open(&entry.id, focused.is_ok(), now);
                            outcome = focused.and_then(|()| self.inbox.flush());
                        } else {
                            outcome = Err(io::Error::other(
                                locale.get("SessionDialogs.NoPanelAssigned"),
                            ));
                        }
                    }
                });
                ui.separator();
            });
        }
        outcome
    }
}

impl Drop for Agents {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

fn panel_identities(session: &Session) -> Vec<PanelIdentity<'_>> {
    session
        .profile
        .groups
        .panels
        .iter()
        .filter_map(|panel| {
            let window = session.linked.get(&panel.id)?;
            Some(PanelIdentity {
                id: &panel.id,
                window: WindowIdentity {
                    handle: i64::try_from(window.id.0).unwrap_or_default(),
                    process: window.process_id.and_then(process_identity),
                },
                live: true,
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

pub(super) fn status_text(locale: Locale, status: Status) -> &'static str {
    locale.get(match status {
        Status::Working => "RuntimePanel.Working",
        Status::Waiting => "RuntimePanel.NeedsInput",
        Status::Done => "RuntimePanel.Done",
        Status::Error => "RuntimePanel.Error",
        _ => "RecoveryReport.Unchecked",
    })
}
