use std::{
    collections::{HashMap, HashSet},
    io,
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use windowdock_agent::AgentSignal;
use windowdock_windows::WindowCandidate;

use super::{Destination, Session};

const AUTOMATIC_INTERVAL: Duration = Duration::from_secs(2);
const RETRY_DELAY: Duration = Duration::from_secs(8);

#[derive(Default)]
pub(super) struct Capture {
    checked: Option<Instant>,
    attempts: HashMap<String, Instant>,
    recent: Vec<CaptureResult>,
}

#[derive(Clone, Debug)]
pub(in crate::desktop) struct Rule {
    source: Value,
    pub id: String,
    pub name: String,
    pub workspace: String,
    pub process: String,
    pub title: String,
    pub executable: String,
    pub directory: String,
    pub enabled: bool,
    pub exclude: bool,
    pub terminal_only: bool,
    pub overflow: bool,
    pub link: bool,
}

impl Rule {
    pub fn from_json(value: &Value) -> Option<Self> {
        value.as_object()?;
        if [
            "Id",
            "Name",
            "WorkspaceId",
            "ProcessPattern",
            "TitlePattern",
            "ExecutablePattern",
            "DirectoryPattern",
        ]
        .iter()
        .any(|key| {
            value
                .get(key)
                .is_some_and(|field| !field.is_null() && !field.is_string())
        }) || ["Enabled", "Exclude", "TerminalOnly", "Overflow", "Link"]
            .iter()
            .any(|key| value.get(key).is_some_and(|field| !field.is_boolean()))
        {
            return None;
        }
        let string = |key| {
            value
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        let boolean = |key| value.get(key).and_then(Value::as_bool).unwrap_or_default();
        Some(Self {
            source: value.clone(),
            id: string("Id"),
            name: string("Name"),
            workspace: string("WorkspaceId"),
            process: string("ProcessPattern"),
            title: string("TitlePattern"),
            executable: string("ExecutablePattern"),
            directory: string("DirectoryPattern"),
            enabled: boolean("Enabled"),
            exclude: boolean("Exclude"),
            terminal_only: boolean("TerminalOnly"),
            overflow: boolean("Overflow"),
            link: boolean("Link"),
        })
    }

    pub fn new(workspace: &str, name: &str) -> Self {
        Self {
            source: json!({}),
            id: windowdock_profile::new_id(),
            name: name.to_owned(),
            workspace: workspace.to_owned(),
            process: String::new(),
            title: String::new(),
            executable: String::new(),
            directory: String::new(),
            enabled: true,
            exclude: false,
            terminal_only: false,
            overflow: true,
            link: false,
        }
    }

    pub fn to_json(&self) -> Value {
        let mut value = self.source.as_object().cloned().unwrap_or_default();
        value.extend(
            [
                ("Id", json!(self.id)),
                ("Name", json!(self.name)),
                ("WorkspaceId", json!(self.workspace)),
                ("ProcessPattern", json!(self.process)),
                ("TitlePattern", json!(self.title)),
                ("ExecutablePattern", json!(self.executable)),
                ("DirectoryPattern", json!(self.directory)),
                ("Enabled", json!(self.enabled)),
                ("Exclude", json!(self.exclude)),
                ("TerminalOnly", json!(self.terminal_only)),
                ("Overflow", json!(self.overflow)),
                ("Link", json!(self.link)),
            ]
            .into_iter()
            .map(|(key, field)| (key.to_owned(), field)),
        );
        Value::Object(value)
    }

    fn matches(&self, candidate: &WindowCandidate, directory: Option<&str>) -> bool {
        if !self.enabled || self.terminal_only && !candidate.is_terminal {
            return false;
        }
        let process = self.process.trim();
        let process = process
            .get(..process.len().saturating_sub(4))
            .filter(|stem| process[stem.len()..].eq_ignore_ascii_case(".exe"))
            .unwrap_or(process);
        wildcard(process, &candidate.process_name)
            && wildcard(&self.title, &candidate.title)
            && known_match(&self.executable, Some(&candidate.executable_path))
            && known_match(&self.directory, directory)
    }
}

pub(in crate::desktop) enum RuleDecision<'a> {
    Excluded(&'a Rule),
    Capture(&'a Rule),
    None,
}

pub(in crate::desktop) fn evaluate_rules<'a>(
    rules: &'a [Rule],
    candidate: &WindowCandidate,
    directory: Option<&str>,
) -> RuleDecision<'a> {
    let mut matched = None;
    for rule in rules
        .iter()
        .filter(|rule| rule.matches(candidate, directory))
    {
        if rule.exclude {
            return RuleDecision::Excluded(rule);
        }
        matched.get_or_insert(rule);
    }
    matched.map_or(RuleDecision::None, RuleDecision::Capture)
}

fn known_match(pattern: &str, value: Option<&str>) -> bool {
    pattern.trim().is_empty()
        || value.is_some_and(|value| !value.trim().is_empty() && wildcard(pattern, value))
}

fn wildcard(pattern: &str, candidate: &str) -> bool {
    let pattern = pattern.trim();
    if pattern.is_empty() {
        return true;
    }
    let pattern = pattern.to_lowercase();
    let candidate = candidate.to_lowercase();
    if !pattern.contains(['*', '?']) {
        return candidate.contains(&pattern);
    }
    let pattern: Vec<_> = pattern.encode_utf16().collect();
    let value: Vec<_> = candidate.encode_utf16().collect();
    let (mut p, mut v, mut checkpoint) = (0, 0, None);
    while v < value.len() {
        match pattern.get(p).copied() {
            Some(42) => {
                p += 1;
                checkpoint = Some((p, v));
            }
            Some(unit) if unit == 63 || unit == value[v] => {
                p += 1;
                v += 1;
            }
            _ => match checkpoint {
                Some((resume, offset)) => {
                    p = resume;
                    v = offset + 1;
                    checkpoint = Some((p, v));
                }
                None => return false,
            },
        }
    }
    pattern[p..].iter().all(|unit| *unit == 42)
}

/// Use hook folders only for an unambiguous console or process identity.
fn directory_for<'a>(
    window: &WindowCandidate,
    unique_process: bool,
    signals: impl Iterator<Item = &'a AgentSignal>,
) -> Option<String> {
    let mut directory: Option<&str> = None;
    for signal in signals {
        let Some(path) = signal
            .directory
            .as_deref()
            .filter(|value| !value.trim().is_empty())
        else {
            continue;
        };
        let console_match = window.class_name == "ConsoleWindowClass"
            && window.process_start_ticks != 0
            && signal.console_handle == window.handle.0 as i64
            && signal.process_chain.as_ref().is_some_and(|chain| {
                chain.iter().any(|process| process.start_ticks != 0)
                    && signal.event_utc_ticks >= window.process_start_ticks as i64
            });
        let process_match = unique_process
            && signal.process_chain.as_ref().is_some_and(|chain| {
                chain.iter().any(|process| {
                    u32::try_from(process.id).ok() == Some(window.process_id)
                        && process.start_ticks == window.process_start_ticks as i64
                })
            });
        if console_match || process_match {
            if directory.is_some_and(|previous| !previous.eq_ignore_ascii_case(path)) {
                return None;
            }
            directory = Some(path);
        }
    }
    directory.map(str::to_owned)
}

pub(in crate::desktop) fn matches_query(text: &str, query: &str) -> bool {
    let text = text.to_lowercase();
    query
        .split_whitespace()
        .all(|term| text.contains(&term.to_lowercase()))
}

#[derive(Clone, Debug)]
pub(in crate::desktop) struct CaptureOptions {
    pub terminals: bool,
    pub minimized: bool,
    pub rules: bool,
    pub query: String,
}

impl Default for CaptureOptions {
    fn default() -> Self {
        Self {
            terminals: false,
            minimized: false,
            rules: true,
            query: String::new(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::desktop) enum CaptureState {
    Ready,
    Added,
    Filtered,
    Minimized,
    Excluded,
    AlreadyDocked,
    Full,
    Failed,
}

impl CaptureState {
    pub const fn key(self) -> &'static str {
        match self {
            Self::Ready => "Workflow.Capture.Ready",
            Self::Added => "Workflow.Capture.Added",
            Self::Filtered => "Workflow.Capture.Filtered",
            Self::Minimized => "Workflow.Capture.Minimized",
            Self::Excluded => "Workflow.Capture.Excluded",
            Self::AlreadyDocked => "Workflow.Capture.AlreadyDocked",
            Self::Full => "Workflow.Capture.Full",
            Self::Failed => "Workflow.Capture.Failed",
        }
    }
}

#[derive(Clone, Debug)]
pub(in crate::desktop) struct CaptureResult {
    pub window: WindowCandidate,
    pub state: CaptureState,
    pub tab: Option<String>,
    pub creates_tab: bool,
    pub link: bool,
    pub explanation: String,
}

struct Plan {
    result: CaptureResult,
    workspace: String,
    destination: Destination,
    directory: Option<String>,
}

pub(super) fn identity(candidate: &WindowCandidate) -> String {
    format!(
        "{}:{}:{}",
        candidate.process_id, candidate.process_start_ticks, candidate.handle.0
    )
}

impl Session {
    pub fn directory_for(
        &self,
        window: &WindowCandidate,
        windows: &[WindowCandidate],
        signals: &[AgentSignal],
    ) -> Option<String> {
        if signals.is_empty() {
            return None;
        }
        let unique_process = window.process_start_ticks != 0
            && !windows.iter().any(|other| {
                other.handle != window.handle
                    && other.process_id == window.process_id
                    && other.process_start_ticks == window.process_start_ticks
            })
            && !self.profile.groups.panels.iter().any(|panel| {
                panel.handle != window.handle.0 as i64
                    && panel.process_id == window.process_id
                    && panel.process_start_ticks == window.process_start_ticks as i64
                    && self.live.contains_key(&panel.id)
            });
        directory_for(window, unique_process, signals.iter())
    }

    pub fn rules(&self) -> Vec<Rule> {
        self.profile
            .settings
            .rules
            .iter()
            .filter_map(Rule::from_json)
            .collect()
    }

    pub fn collection_results(&self) -> &[CaptureResult] {
        &self.capture.recent
    }

    pub fn preview_collection(
        &self,
        windows: &[WindowCandidate],
        options: &CaptureOptions,
        signals: &[AgentSignal],
    ) -> Vec<CaptureResult> {
        let mut used: HashMap<_, usize> = HashMap::new();
        for panel in &self.profile.groups.panels {
            if self.live.contains_key(&panel.id) {
                *used.entry(panel.workspace_id.as_str()).or_default() += 1;
            }
        }
        self.collection_plan(windows, options, signals)
            .into_iter()
            .map(
                |Plan {
                     mut result,
                     workspace,
                     destination,
                     ..
                 }| {
                    if result.state != CaptureState::Ready {
                        return result;
                    }
                    let tab = self
                        .profile
                        .settings
                        .workspaces
                        .iter()
                        .find(|tab| {
                            tab.id == workspace
                                && used.get(tab.id.as_str()).copied().unwrap_or(0) < tab.capacity
                        })
                        .or_else(|| {
                            self.profile.settings.workspaces.iter().find(|tab| {
                                tab.overflow_for.as_deref() == Some(&workspace)
                                    && used.get(tab.id.as_str()).copied().unwrap_or(0)
                                        < tab.capacity
                            })
                        });
                    if let Some(tab) = tab {
                        *used.entry(&tab.id).or_default() += 1;
                        result.tab = Some(tab.name.clone());
                    } else if matches!(destination, Destination::Overflow { create: true }) {
                        result.creates_tab = true;
                    } else {
                        result.state = CaptureState::Full;
                    }
                    result
                },
            )
            .collect()
    }

    pub fn collect(
        &mut self,
        windows: &[WindowCandidate],
        options: &CaptureOptions,
        signals: &[AgentSignal],
    ) -> usize {
        let plan = self.collection_plan(windows, options, signals);
        let mut added = 0;
        self.capture.recent = plan
            .into_iter()
            .map(
                |Plan {
                     mut result,
                     workspace,
                     destination,
                     directory,
                 }| {
                    if result.state != CaptureState::Ready {
                        return result;
                    }
                    if matches!(destination, Destination::Overflow { create: false })
                        && self.destination_slot(&workspace, destination).is_none()
                    {
                        result.state = CaptureState::Full;
                        return result;
                    }
                    match self.attach_with(
                        &result.window,
                        &workspace,
                        destination,
                        result.link,
                        directory,
                    ) {
                        Ok(id) => {
                            result.state = CaptureState::Added;
                            added += 1;
                            result.tab = self
                                .profile
                                .groups
                                .panels
                                .iter()
                                .find(|panel| panel.id == id)
                                .and_then(|panel| {
                                    self.profile.settings.workspace(&panel.workspace_id)
                                })
                                .map(|tab| tab.name.clone());
                        }
                        Err(error) => {
                            result.state = CaptureState::Failed;
                            result.explanation = error.to_string();
                        }
                    }
                    result
                },
            )
            .collect();
        added
    }

    fn collection_plan(
        &self,
        windows: &[WindowCandidate],
        options: &CaptureOptions,
        signals: &[AgentSignal],
    ) -> Vec<Plan> {
        let rules = self.rules();
        let mut seen = HashSet::new();
        windows
            .iter()
            .filter(|window| seen.insert(window.handle))
            .map(|window| {
                let folder = self.directory_for(window, windows, signals);
                let mut state = CaptureState::Ready;
                let mut rule = None;
                let searchable = format!(
                    "{} {} {} {}",
                    window.title,
                    window.process_name,
                    window.executable_path,
                    folder.as_deref().unwrap_or_default()
                );
                if !self.can_capture(window) {
                    state = CaptureState::AlreadyDocked;
                } else if options.terminals && !window.is_terminal
                    || !matches_query(&searchable, &options.query)
                {
                    state = CaptureState::Filtered;
                } else {
                    match evaluate_rules(&rules, window, folder.as_deref()) {
                        RuleDecision::Excluded(exclusion) => {
                            state = CaptureState::Excluded;
                            rule = Some(exclusion);
                        }
                        RuleDecision::Capture(matched) if options.rules => rule = Some(matched),
                        _ => {}
                    }
                    if state == CaptureState::Ready && window.is_minimized && !options.minimized {
                        state = CaptureState::Minimized;
                    }
                }
                Plan {
                    workspace: rule
                        .and_then(|rule| self.profile.settings.workspace(&rule.workspace))
                        .unwrap_or_else(|| self.profile.settings.current())
                        .id
                        .clone(),
                    destination: Destination::Overflow {
                        create: rule.is_none_or(|rule| rule.overflow),
                    },
                    directory: folder,
                    result: CaptureResult {
                        window: window.clone(),
                        state,
                        tab: None,
                        creates_tab: false,
                        link: rule.is_some_and(|rule| rule.link && !rule.exclude),
                        explanation: rule.map_or_else(String::new, |rule| rule.name.clone()),
                    },
                }
            })
            .collect()
    }

    pub fn run_automatic_rules(&mut self, signals: &[AgentSignal]) -> io::Result<bool> {
        if !self.profile.settings.automatic_rules
            || self
                .capture
                .checked
                .is_some_and(|time| time.elapsed() < AUTOMATIC_INTERVAL)
        {
            return Ok(false);
        }
        let now = Instant::now();
        self.capture.checked = Some(now);
        let rules = self.rules();
        if !rules.iter().any(|rule| rule.enabled && !rule.exclude) {
            return Ok(false);
        }
        let windows = self.catalog_including_minimized(true)?;
        let suppressed: HashSet<_> = self.profile.groups.suppressed.iter().cloned().collect();
        self.capture
            .attempts
            .retain(|_, attempted| now.duration_since(*attempted) < RETRY_DELAY);
        let mut changed = false;
        for window in windows.iter().filter(|window| !window.is_minimized) {
            let id = identity(window);
            if suppressed.contains(&id) || self.capture.attempts.contains_key(&id) {
                continue;
            }
            let directory = self.directory_for(window, &windows, signals);
            if let RuleDecision::Capture(rule) =
                evaluate_rules(&rules, window, directory.as_deref())
                && self.profile.settings.workspace(&rule.workspace).is_some()
            {
                self.capture.attempts.insert(id, now);
                let destination = Destination::Overflow {
                    create: rule.overflow,
                };
                match self.attach_with(window, &rule.workspace, destination, rule.link, directory) {
                    Ok(_) => changed = true,
                    Err(error) => eprintln!("WindowDock capture rule: {error}"),
                }
            }
        }
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcard_preserves_substring_and_glob_semantics() {
        assert!(wildcard(" terminal ", "Windows Terminal"));
        assert!(wildcard("**CODE?*", "My CodeX Window"));
        assert!(wildcard("*Résumé*?", "Résumé 2"));
        assert!(wildcard("test??", "test😀"));
        assert!(!wildcard("t*rm?nal", "Windows Terminal"));
        assert!(!known_match("C:\\repos\\*", None));
        assert!(known_match(" ", None));
    }

    #[test]
    fn edited_rule_roundtrips_legacy_and_unknown_fields() {
        let raw = json!({
            "Id": "saved",
            "Enabled": true,
            "Link": true,
            "DirectoryPattern": "checkout",
            "FutureField": ["keep"]
        });
        let mut rule = Rule::from_json(&raw).expect("rule");
        rule.directory = "worktree".into();
        let saved = rule.to_json();
        assert_eq!(saved["DirectoryPattern"], "worktree");
        assert_eq!(saved["FutureField"], raw["FutureField"]);
        assert_eq!(saved["Link"], true);
    }

    #[test]
    fn malformed_rule_cannot_turn_a_narrow_filter_into_a_global_match() {
        let invalid = json!({"Enabled": true, "ProcessPattern": 500});
        assert!(Rule::from_json(&invalid).is_none());
    }
}
