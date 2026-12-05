use std::cmp::Ordering;
use std::collections::BTreeMap;

use crate::{AgentSignal, Inbox, InboxContext, InboxEntry, InboxMode, Status, WindowIdentity};

const MAX_TRACKED_SESSIONS: usize = 2048;
const MAX_EARLY_SIGNALS: usize = 512;

#[derive(Clone, Copy, Debug)]
pub struct PanelIdentity<'a> {
    pub id: &'a str,
    pub window: WindowIdentity,
    pub live: bool,
    pub agent_id: Option<&'a str>,
    pub hook_sessions: &'a [String],
    pub inbox: InboxContext<'a>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Activity {
    pub key: String,
    pub panel_id: Option<String>,
    pub signal: AgentSignal,
    pub last_seen: i64,
    pub state_since: i64,
    pub inbox_id: Option<String>,
}

impl Activity {
    pub fn needs_attention(&self) -> bool {
        self.signal.status.needs_attention()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PanelActivity {
    pub status: Status,
    pub message: Option<String>,
    pub directory: Option<String>,
    pub latest_event_ticks: i64,
    attention: bool,
}

impl PanelActivity {
    pub fn is_attention_badge(&self) -> bool {
        self.attention
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Observation {
    pub acknowledged: bool,
    pub panel_id: Option<String>,
    pub inbox_id: Option<String>,
    pub changed: bool,
}

#[derive(Default)]
pub struct ActivityTracker {
    sessions: BTreeMap<String, Activity>,
    panel_state: BTreeMap<String, PanelActivity>,
    early: BTreeMap<String, (i64, AgentSignal)>,
}

/// Matches the strongest available hint and refuses ambiguous process or session identities.
pub fn resolve_panel<'a, 'data>(
    signal: &AgentSignal,
    panels: &'a [PanelIdentity<'data>],
    process_unique: impl FnOnce(&PanelIdentity<'data>) -> bool,
) -> Option<&'a PanelIdentity<'data>> {
    let active = || panels.iter().filter(|panel| panel.live);
    if signal.handle != 0 {
        return active().find(|panel| signal.handle == panel.window.handle);
    }
    if let Some(id) = signal.agent_id.as_deref().filter(|id| !id.is_empty()) {
        match unique(active().filter(|panel| panel.agent_id == Some(id))) {
            Possible::One(panel) => return Some(panel),
            Possible::Multiple => return None,
            Possible::None => {}
        }
    }
    if let Some(key) = &signal.session_key {
        match unique(active().filter(|panel| panel.hook_sessions.contains(key))) {
            Possible::One(panel) => return Some(panel),
            Possible::Multiple => return None,
            Possible::None => {}
        }
    }
    if signal.console_handle != 0
        && let Some(panel) = active().find(|panel| panel.window.handle == signal.console_handle)
    {
        return Some(panel);
    }
    let chain = signal.process_chain.as_ref()?;
    match unique(active().filter(|panel| {
        panel
            .window
            .process
            .is_some_and(|process| process.start_ticks > 0 && chain.contains(&process))
    })) {
        Possible::One(panel) if process_unique(panel) => Some(panel),
        _ => None,
    }
}

pub fn resolve_inbox_panel<'a, 'data>(
    entry: &InboxEntry,
    panels: &'a [PanelIdentity<'data>],
    can_open: impl FnOnce(&PanelIdentity<'data>) -> bool,
) -> Option<&'a PanelIdentity<'data>> {
    let mut live = panels.iter().filter(|panel| panel.live);
    if entry.key.starts_with("panel:") {
        return live.find(|panel| Some(panel.id) == entry.panel_id.as_deref());
    }
    match unique(live.filter(|panel| panel.hook_sessions.contains(&entry.key))) {
        Possible::One(panel) if can_open(panel) => Some(panel),
        _ => None,
    }
}

enum Possible<T> {
    None,
    One(T),
    Multiple,
}

fn unique<T>(mut values: impl Iterator<Item = T>) -> Possible<T> {
    match (values.next(), values.next()) {
        (Some(_), Some(_)) => Possible::Multiple,
        (Some(only), None) => Possible::One(only),
        _ => Possible::None,
    }
}

impl ActivityTracker {
    /// Includes initial and clear signals, which can still prove a recovered conversation.
    pub fn signals(&self) -> impl Iterator<Item = &AgentSignal> {
        self.sessions.values().map(|activity| &activity.signal)
    }

    pub fn activities(&self) -> Vec<&Activity> {
        let mut activities: Vec<_> = self
            .sessions
            .values()
            .filter(|item| item.signal.status != Status::Clear)
            .collect();
        activities.sort_by(|first, second| {
            match (first.needs_attention(), second.needs_attention()) {
                (true, false) => Ordering::Less,
                (false, true) => Ordering::Greater,
                (true, true) => first.state_since.cmp(&second.state_since),
                (false, false) => second.last_seen.cmp(&first.last_seen),
            }
        });
        activities
    }

    pub fn activity(&self, key: &str) -> Option<&Activity> {
        self.sessions.get(key)
    }
    pub fn panel(&self, panel_id: &str) -> Option<&PanelActivity> {
        self.panel_state.get(panel_id)
    }

    pub fn clear_panel_attention(&mut self, panel_id: &str) -> bool {
        self.panel_state
            .get_mut(panel_id)
            .is_some_and(|panel| std::mem::take(&mut panel.attention))
    }

    pub fn has_working_hook_session(&self, panels: &[PanelIdentity<'_>]) -> bool {
        self.sessions.values().any(|session| {
            session.signal.session_key.is_some()
                && session.signal.status == Status::Working
                && session
                    .panel_id
                    .as_deref()
                    .is_some_and(|id| panels.iter().any(|panel| panel.live && panel.id == id))
        })
    }

    pub fn observe(
        &mut self,
        signal: AgentSignal,
        panels: &[PanelIdentity<'_>],
        process_unique: impl FnOnce(&PanelIdentity<'_>) -> bool,
        inbox: &mut Inbox,
        now: i64,
    ) -> Observation {
        if !signal.is_valid(now) {
            return Observation::default();
        }
        if signal.status == Status::Probe {
            return Observation {
                acknowledged: true,
                ..Observation::default()
            };
        }
        let panel = resolve_panel(&signal, panels, process_unique);
        let mut outcome = Observation {
            acknowledged: panel.is_some(),
            panel_id: panel.map(|panel| panel.id.to_owned()),
            ..Observation::default()
        };
        let key = if let Some(key) = &signal.session_key {
            key.clone()
        } else if let Some(panel) = panel {
            format!("panel:{}", panel.id)
        } else {
            self.remember_early(signal, now);
            return outcome;
        };

        let previous = self.sessions.get(&key);
        if previous.is_some_and(|entry| stale(&signal, entry.signal.event_utc_ticks))
            || signal.session_key.is_none()
                && panel
                    .and_then(|panel| self.panel_state.get(panel.id))
                    .is_some_and(|entry| stale(&signal, entry.latest_event_ticks))
        {
            return outcome;
        }
        let changed_status = previous.is_none_or(|entry| entry.signal.status != signal.status);
        let state_since = if changed_status {
            now
        } else {
            previous.map_or(now, |entry| entry.state_since)
        };
        if let Some(panel) = panel {
            self.update_panel(panel.id, &signal);
        }
        if signal.session_viewed
            && let Some(previous) = self.sessions.get_mut(&key)
            && previous.signal.status != Status::Clear
        {
            if panel.is_some() && previous.panel_id != outcome.panel_id {
                previous.panel_id.clone_from(&outcome.panel_id);
                outcome.changed = true;
            }
            return outcome;
        }

        if changed_status && signal.status.goes_in_inbox() {
            let context = panel.map_or_else(InboxContext::default, |panel| InboxContext {
                panel_id: Some(panel.id),
                ..panel.inbox
            });
            outcome.inbox_id = inbox.record(&key, &signal, context, now, InboxMode::Live);
        }
        self.sessions.insert(
            key.clone(),
            Activity {
                key,
                panel_id: outcome.panel_id.clone(),
                signal,
                last_seen: now,
                state_since,
                inbox_id: outcome.inbox_id.clone(),
            },
        );
        shrink(&mut self.sessions, MAX_TRACKED_SESSIONS, |item| {
            item.last_seen
        });
        outcome.changed = true;
        outcome
    }

    /// Associates an existing session without sending another notification.
    pub fn bind(&mut self, key: &str, panel_id: &str) -> bool {
        let Some(entry) = self.sessions.get_mut(key) else {
            return false;
        };
        if entry.signal.session_key.is_none() || entry.panel_id.as_deref() == Some(panel_id) {
            return false;
        }
        entry.panel_id = Some(panel_id.to_owned());
        let signal = entry.signal.clone();
        self.update_panel(panel_id, &signal);
        true
    }

    pub fn detach_panel(&mut self, panel_id: &str) {
        self.panel_state.remove(panel_id);
        self.sessions.remove(&format!("panel:{panel_id}"));
        for entry in self.sessions.values_mut() {
            if entry.panel_id.as_deref() == Some(panel_id) {
                entry.panel_id = None;
            }
        }
    }

    pub fn take_early_signal(&mut self, agent_id: &str) -> Option<AgentSignal> {
        self.early.remove(agent_id).map(|(_, signal)| signal)
    }

    fn remember_early(&mut self, signal: AgentSignal, now: i64) {
        let Some(id) = signal.agent_id.as_deref().filter(|id| !id.is_empty()) else {
            return;
        };
        if self
            .early
            .get(id)
            .is_some_and(|(_, earlier)| stale(&signal, earlier.event_utc_ticks))
        {
            return;
        }
        self.early.insert(id.to_owned(), (now, signal));
        shrink(&mut self.early, MAX_EARLY_SIGNALS, |(time, _)| *time);
    }

    fn update_panel(&mut self, panel_id: &str, signal: &AgentSignal) {
        let state = self.panel_state.entry(panel_id.to_owned()).or_default();
        if stale(signal, state.latest_event_ticks) {
            return;
        }
        if signal
            .directory
            .as_deref()
            .is_some_and(|directory| !directory.trim().is_empty())
        {
            state.directory.clone_from(&signal.directory);
        }
        if !signal.session_viewed {
            state.latest_event_ticks = state.latest_event_ticks.max(signal.event_utc_ticks);
            state.status = signal.status;
            state.message.clone_from(&signal.message);
            state.attention = signal.status.goes_in_inbox();
        }
    }
}

fn stale(signal: &AgentSignal, latest: i64) -> bool {
    signal.event_utc_ticks > 0 && signal.event_utc_ticks < latest
}

fn shrink<V>(entries: &mut BTreeMap<String, V>, limit: usize, time: impl Fn(&V) -> i64) {
    if entries.len() > limit {
        let oldest = entries
            .iter()
            .min_by_key(|(_, entry)| time(entry))
            .map(|(key, _)| key.clone());
        if let Some(oldest) = oldest {
            entries.remove(&oldest);
        }
    }
}
