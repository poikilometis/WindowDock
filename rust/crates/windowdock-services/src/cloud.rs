use std::{
    collections::{HashMap, HashSet},
    env, thread,
    time::{Duration, Instant},
};

use jiff::Timestamp;
use serde_json::Value;
use url::Url;
use windowdock_http::{Method, Proxy};

pub use crate::http_json::Failure;
use crate::http_json::{Request, json};

const COPILOT_TOKEN: &str = "WINDOWDOCK_GITHUB_AGENT_TOKEN";
const CLAUDE_TOKEN: &str = "ANTHROPIC_API_KEY";
const GITHUB_API: &str = "https://api.github.com";
const CLAUDE_API: &str = "https://api.anthropic.com";
const CLAUDE_CONSOLE: &str = "https://platform.claude.com/sessions";
const MAX_RESULTS: usize = 100;
const CLOUD_TIMEOUT: Duration = Duration::from_secs(15);
const DETAIL_FRESHNESS: Duration = Duration::from_secs(8 * 60);

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Provider {
    Copilot,
    Claude,
}

impl Provider {
    pub fn name(self) -> &'static str {
        match self {
            Self::Copilot => "GitHub Copilot",
            Self::Claude => "Claude Managed Agents",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    Working,
    Waiting,
    Done,
    Error,
    Closed,
    Queued,
    Idle,
    Unknown,
}

impl State {
    fn parse(value: &str) -> Self {
        match value {
            "running" | "in_progress" | "active" | "rescheduling" => Self::Working,
            "waiting_for_user" | "waiting_for_input" | "requires_action" | "input_required" => {
                Self::Waiting
            }
            "completed" | "succeeded" => Self::Done,
            "failed" | "timed_out" | "error" => Self::Error,
            "cancelled" | "terminated" | "archived" => Self::Closed,
            "queued" | "created" => Self::Queued,
            "idle" | "idled" => Self::Idle,
            _ => Self::Unknown,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::Waiting => "waiting",
            Self::Done => "done",
            Self::Error => "error",
            Self::Closed => "closed",
            Self::Queued => "queued",
            Self::Idle => "idle",
            Self::Unknown => "unknown",
        }
    }

    pub fn needs_attention(self) -> bool {
        matches!(self, Self::Waiting | Self::Error)
    }
}

#[derive(Clone, Debug)]
pub struct Agent {
    pub provider: Provider,
    pub id: String,
    pub title: String,
    pub state: State,
    pub repository: String,
    pub updated: Option<Timestamp>,
    pub session_url: Option<Url>,
    pub pull_request_url: Option<Url>,
    checked: Option<Instant>,
}

impl Agent {
    pub fn same_session(&self, other: &Self) -> bool {
        self.provider == other.provider
            && self.id == other.id
            && self.repository.eq_ignore_ascii_case(&other.repository)
    }

    pub fn display_name(&self) -> &str {
        if self.title.is_empty() {
            &self.id
        } else {
            &self.title
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Sources {
    repositories: Vec<String>,
    pub claude: bool,
}

impl Sources {
    pub fn new(repositories: &str, claude: bool) -> Self {
        let mut unique = HashSet::new();
        let repositories = repositories
            .split(|c: char| c.is_ascii_whitespace() || c == ',')
            .filter(|value| valid_repository(value))
            .filter(|value| unique.insert(value.to_ascii_lowercase()))
            .take(8)
            .map(str::to_owned)
            .collect();
        Self {
            repositories,
            claude,
        }
    }

    pub fn repositories(&self) -> &[String] {
        &self.repositories
    }

    pub fn is_empty(&self) -> bool {
        self.repositories.is_empty() && !self.claude
    }
}

#[derive(Clone, Debug, Default)]
pub struct CloudResult {
    pub agents: Vec<Agent>,
    pub errors: Vec<SourceError>,
}

impl CloudResult {
    pub fn notification_changes<'a>(
        &'a self,
        previous: &'a Self,
        notify_on_completion: bool,
    ) -> impl Iterator<Item = &'a Agent> {
        self.agents.iter().filter(move |item| {
            (item.state.needs_attention() || notify_on_completion && item.state == State::Done)
                && previous
                    .agents
                    .iter()
                    .any(|old| old.same_session(item) && old.state != item.state)
        })
    }
}

#[derive(Clone, Debug)]
pub struct SourceError {
    pub source: String,
    pub failure: Failure,
}

struct Credentials {
    copilot: Option<String>,
    claude: Option<String>,
    workspace: Option<String>,
}

impl Credentials {
    fn read() -> Self {
        let read = |key| env::var(key).ok().filter(|value| !value.trim().is_empty());
        Self {
            copilot: [COPILOT_TOKEN, "GH_TOKEN", "GITHUB_TOKEN"]
                .into_iter()
                .find_map(read),
            claude: read(CLAUDE_TOKEN),
            workspace: read("ANTHROPIC_WORKSPACE_ID"),
        }
    }
}

pub fn refresh(sources: &Sources, previous: &[Agent]) -> CloudResult {
    refresh_with(
        &get,
        sources,
        &Credentials::read(),
        previous,
        Instant::now() + CLOUD_TIMEOUT,
    )
}

type Headers<'a> = [(&'a str, &'a str)];

fn refresh_with(
    get: &(impl Fn(&str, &Headers<'_>, Instant) -> Result<Value, Failure> + Sync),
    sources: &Sources,
    credentials: &Credentials,
    previous: &[Agent],
    deadline: Instant,
) -> CloudResult {
    thread::scope(|scope| {
        let github = sources
            .repositories
            .iter()
            .map(|repository| {
                scope.spawn(move || {
                    let result = credentials
                        .copilot
                        .as_deref()
                        .ok_or(Failure::MissingToken(COPILOT_TOKEN))
                        .and_then(|token| github(get, repository, token, deadline));
                    result_for(Provider::Copilot, repository, result, previous)
                })
            })
            .collect::<Vec<_>>();
        let claude = sources.claude.then(|| {
            scope.spawn(move || {
                let result = credentials
                    .claude
                    .as_deref()
                    .ok_or(Failure::MissingToken(CLAUDE_TOKEN))
                    .and_then(|token| {
                        claude(
                            get,
                            token,
                            credentials.workspace.as_deref(),
                            previous,
                            deadline,
                        )
                    });
                result_for(Provider::Claude, "", result, previous)
            })
        });
        let mut output = CloudResult::default();
        for request in github.into_iter().chain(claude) {
            let (items, error) = request.join().expect("cloud request worker did not panic");
            output.agents.extend(items);
            output.errors.extend(error);
        }
        output
            .agents
            .sort_by_key(|agent| std::cmp::Reverse((agent.state.needs_attention(), agent.updated)));
        output
    })
}

fn result_for(
    provider: Provider,
    repository: &str,
    result: Result<Vec<Agent>, Failure>,
    previous: &[Agent],
) -> (Vec<Agent>, Option<SourceError>) {
    match result {
        Ok(items) => (items, None),
        Err(failure) => {
            let retained = match failure {
                Failure::MissingToken(_) | Failure::Http(401 | 403) => Vec::new(),
                _ => previous
                    .iter()
                    .filter(|agent| {
                        agent.provider == provider
                            && agent.repository.eq_ignore_ascii_case(repository)
                    })
                    .cloned()
                    .collect(),
            };
            let source = if provider == Provider::Copilot {
                format!("GitHub · {repository}")
            } else {
                provider.name().into()
            };
            (retained, Some(SourceError { source, failure }))
        }
    }
}

fn github(
    get: &impl Fn(&str, &Headers<'_>, Instant) -> Result<Value, Failure>,
    repository: &str,
    token: &str,
    deadline: Instant,
) -> Result<Vec<Agent>, Failure> {
    let endpoint =
        format!("{GITHUB_API}/agents/repos/{repository}/tasks?per_page=30&is_archived=false");
    let auth = format!("Bearer {token}");
    let value = get(
        &endpoint,
        &[
            ("Authorization", &auth),
            ("Accept", "application/vnd.github+json"),
            ("X-GitHub-Api-Version", "2026-03-10"),
        ],
        deadline,
    )?;
    let mut ids = HashSet::new();
    Ok(list(&value, "tasks")
        .filter_map(|task| {
            let id = string(task, "id");
            if !valid_id(id) || !ids.insert(id) {
                return None;
            }
            let result = list(task, "artifacts")
                .filter(|artifact| string(artifact, "type") == "pull")
                .find_map(|artifact| artifact["data"]["id"].as_u64().filter(|id| *id != 0));
            Some(Agent {
                provider: Provider::Copilot,
                id: id.into(),
                title: label(string(task, "name")),
                state: State::parse(string(task, "state")),
                repository: repository.into(),
                updated: updated(task),
                session_url: safe_link(string(task, "html_url"), "github.com"),
                pull_request_url: result.and_then(|id| {
                    Url::parse(&format!("https://github.com/{repository}/pull/{id}")).ok()
                }),
                checked: None,
            })
        })
        .collect())
}

fn claude(
    get: &(impl Fn(&str, &Headers<'_>, Instant) -> Result<Value, Failure> + Sync),
    token: &str,
    workspace: Option<&str>,
    previous: &[Agent],
    deadline: Instant,
) -> Result<Vec<Agent>, Failure> {
    let mut headers = vec![
        ("x-api-key", token),
        ("anthropic-version", "2026-10-21"),
        ("anthropic-beta", "managed-agents-2026-04-01"),
    ];
    if let Some(workspace) = workspace {
        headers.push(("anthropic-workspace-id", workspace));
    }
    let value = get(
        &format!("{CLAUDE_API}/v1/sessions?limit=30"),
        &headers,
        deadline,
    )?;
    let mut ids = HashSet::new();
    let mut sessions: Vec<_> = list(&value, "data")
        .filter_map(|item| {
            let id = string(item, "id");
            if !valid_id(id) || !ids.insert(id) {
                return None;
            }
            let title = string(item, "title");
            Some(Agent {
                provider: Provider::Claude,
                id: id.into(),
                title: label(if title.is_empty() {
                    string(item, "name")
                } else {
                    title
                }),
                state: State::parse(string(item, "status")),
                repository: String::new(),
                updated: updated(item),
                session_url: safe_link(string(item, "url"), "platform.claude.com")
                    .or_else(|| Url::parse(CLAUDE_CONSOLE).ok()),
                pull_request_url: None,
                checked: None,
            })
        })
        .collect();
    sessions.sort_by_key(|session| std::cmp::Reverse(session.updated));
    let previous: HashMap<_, _> = previous
        .iter()
        .filter(|agent| agent.provider == Provider::Claude)
        .map(|agent| (agent.id.as_str(), agent))
        .collect();
    thread::scope(|scope| {
        for session in sessions
            .iter_mut()
            .filter(|item| matches!(item.state, State::Idle | State::Closed))
            .take(8)
        {
            if let Some(cached) = previous.get(session.id.as_str())
                && cached.updated.is_some()
                && cached.updated == session.updated
                && cached
                    .checked
                    .is_some_and(|time| time.elapsed() < DETAIL_FRESHNESS)
            {
                session.state = cached.state;
                session.checked = cached.checked;
            } else if valid_claude_id(&session.id) {
                let headers = &headers;
                scope.spawn(move || {
                    let endpoint = format!(
                        "{CLAUDE_API}/v1/sessions/{}/events?limit=8&order=desc&types=session.status_idle&types=session.error&types=session.status_running&types=session.status_terminated&types=user.interrupt",
                        session.id
                    );
                    if let Ok(value) = get(&endpoint, headers, deadline) {
                        session.state = detail_state(session.state, &value);
                        session.checked = Some(Instant::now());
                    }
                });
            }
        }
    });
    Ok(sessions)
}

fn detail_state(state: State, value: &Value) -> State {
    let mut events = list(value, "data");
    while let Some(event) = events.next() {
        match string(event, "type") {
            "session.status_terminated" | "user.interrupt" => continue,
            "session.error" => return State::Error,
            "session.status_idle" if state == State::Idle => {
                return match string(&event["stop_reason"], "type") {
                    "requires_action" | "budget_reached" => State::Waiting,
                    "end_turn"
                        if events.next().is_some_and(|prior| {
                            string(prior, "type") == "session.status_running"
                        }) =>
                    {
                        State::Done
                    }
                    _ => state,
                };
            }
            _ => break,
        }
    }
    state
}

fn get(endpoint: &str, headers: &Headers<'_>, deadline: Instant) -> Result<Value, Failure> {
    let url = Url::parse(endpoint).map_err(|_| Failure::Unavailable)?;
    if !matches!(url.host_str(), Some("api.github.com" | "api.anthropic.com"))
        || url.scheme() != "https"
        || url.port_or_known_default() != Some(443)
    {
        return Err(Failure::Unavailable);
    }
    json(
        Request {
            url: &url,
            proxy: Proxy::Configured,
            method: Method::Get,
            headers,
            body: &[],
        },
        deadline,
    )
}

fn valid_repository(value: &str) -> bool {
    let Some((owner, repository)) = value.split_once('/') else {
        return false;
    };
    (1..=39).contains(&owner.len())
        && owner.as_bytes()[0].is_ascii_alphanumeric()
        && owner
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        && (1..=100).contains(&repository.len())
        && repository
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
        && !matches!(repository, "." | "..")
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 256 && !id.chars().any(char::is_control)
}

fn valid_claude_id(id: &str) -> bool {
    id.starts_with("sesn_")
        && id.len() <= 100
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn label(value: &str) -> String {
    value
        .chars()
        .filter(|ch| !ch.is_control())
        .take(512)
        .collect()
}

fn safe_link(value: &str, host: &str) -> Option<Url> {
    let url = Url::parse(value).ok()?;
    (url.scheme() == "https"
        && url.port_or_known_default() == Some(443)
        && url.host_str() == Some(host)
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(url)
}

fn string<'a>(item: &'a Value, key: &str) -> &'a str {
    item[key].as_str().unwrap_or_default()
}

fn list<'a>(item: &'a Value, field: &str) -> impl Iterator<Item = &'a Value> {
    item[field]
        .as_array()
        .into_iter()
        .flatten()
        .take(MAX_RESULTS)
}

fn updated(item: &Value) -> Option<Timestamp> {
    string(item, "updated_at")
        .parse()
        .ok()
        .or_else(|| string(item, "created_at").parse().ok())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use serde_json::json;

    use super::*;

    #[test]
    fn refresh_exposes_every_eligible_transition_once() {
        let agent = |id: &str, state| Agent {
            provider: Provider::Copilot,
            id: id.into(),
            title: String::new(),
            state,
            repository: "owner/repo".into(),
            updated: None,
            session_url: None,
            pull_request_url: None,
            checked: None,
        };
        let before = CloudResult {
            agents: vec![
                agent("prompt", State::Working),
                agent("failure", State::Working),
                agent("completed", State::Working),
                agent("unchanged", State::Waiting),
            ],
            errors: Vec::new(),
        };
        let after = CloudResult {
            agents: vec![
                agent("prompt", State::Waiting),
                agent("failure", State::Error),
                agent("completed", State::Done),
                agent("unchanged", State::Waiting),
                agent("new", State::Waiting),
            ],
            errors: Vec::new(),
        };
        let alerts = |completion| {
            after
                .notification_changes(&before, completion)
                .map(|agent| agent.id.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(alerts(false), ["prompt", "failure"]);
        assert_eq!(alerts(true), ["prompt", "failure", "completed"]);
        assert_eq!(after.notification_changes(&after, true).count(), 0);
    }

    #[test]
    fn provider_requests_are_read_only_scoped_and_handle_attention_and_cache() {
        let sources = Sources::new(
            "Owner/Repo owner/repo bad/../part owner/../bad host/name?extra",
            true,
        );
        assert_eq!(sources.repositories(), ["Owner/Repo"]);
        let credentials = Credentials {
            copilot: Some("example-github-token".into()),
            claude: Some("example-anthropic-key".into()),
            workspace: Some("ws_fixture".into()),
        };
        let events = AtomicUsize::new(0);
        let get = |endpoint: &str, headers: &Headers<'_>, _: Instant| {
            if endpoint.starts_with(GITHUB_API) {
                assert_eq!(
                    endpoint,
                    "https://api.github.com/agents/repos/Owner/Repo/tasks?per_page=30&is_archived=false",
                );
                assert!(headers.contains(&("Authorization", "Bearer example-github-token")));
                assert!(!headers.iter().any(|(name, _)| *name == "x-api-key"));
                return Ok(json!({ "tasks": [
                    {
                        "id": "copilot-task",
                        "name": "Review worksheet",
                        "state": "waiting_for_user",
                        "updated_at": "2026-12-01T04:30:01Z",
                        "html_url": "https://github.com@outside.invalid/",
                        "artifacts": [{"type":"pull", "data":{"id":17}}]
                    }
                ] }));
            }
            assert!(endpoint.starts_with(CLAUDE_API));
            assert!(headers.contains(&("x-api-key", "example-anthropic-key")));
            assert!(headers.contains(&("anthropic-workspace-id", "ws_fixture")));
            assert!(!headers.iter().any(|(name, _)| *name == "Authorization"));
            if endpoint.contains("/events?") {
                assert!(
                    endpoint
                        .starts_with("https://api.anthropic.com/v1/sessions/sesn_fixture/events?")
                );
                events.fetch_add(1, Ordering::Relaxed);
                Ok(json!({ "data":[
                    {"type":"user.interrupt"},
                    {"type":"session.status_idle", "stop_reason":{"type":"requires_action"}}
                ] }))
            } else {
                Ok(json!({ "data":[
                    {"id":"sesn_fixture","title":"Claude review","status":"idle","updated_at":"2026-12-01T04:32:10Z","url":"https://platform.claude.com:444/sessions/fixture"},
                    {"id":"sesn_../../redirect","status":"idle"}
                ] }))
            }
        };
        let result = refresh_with(&get, &sources, &credentials, &[], Instant::now());
        assert!(result.errors.is_empty());
        assert_eq!(result.agents.len(), 3);
        assert_eq!(result.agents[0].provider, Provider::Claude);
        assert_eq!(result.agents[0].state, State::Waiting);
        assert_eq!(
            result.agents[0].session_url.as_ref().unwrap().as_str(),
            CLAUDE_CONSOLE
        );
        let github = &result.agents[1];
        assert_eq!(github.state, State::Waiting);
        assert!(github.session_url.is_none());
        assert_eq!(
            github.pull_request_url.as_ref().unwrap().as_str(),
            "https://github.com/Owner/Repo/pull/17"
        );
        let refreshed = refresh_with(&get, &sources, &credentials, &result.agents, Instant::now());
        assert_eq!(refreshed.agents[0].state, State::Waiting);
        assert_eq!(events.load(Ordering::Relaxed), 1);

        let denied = |endpoint: &str, _: &Headers<'_>, _: Instant| {
            if endpoint.starts_with(GITHUB_API) {
                Err(Failure::Http(401))
            } else {
                Err(Failure::Unavailable)
            }
        };
        let stale = refresh_with(
            &denied,
            &sources,
            &credentials,
            &result.agents,
            Instant::now(),
        );
        assert_eq!(stale.errors.len(), 2);
        assert_eq!(stale.agents.len(), 2);
        assert!(
            stale
                .agents
                .iter()
                .all(|item| item.provider == Provider::Claude)
        );
        let missing = Credentials {
            copilot: None,
            claude: None,
            workspace: None,
        };
        let never =
            |_: &str, _: &Headers<'_>, _: Instant| panic!("No network request without credentials");
        let unread = refresh_with(&never, &sources, &missing, &result.agents, Instant::now());
        assert!(unread.agents.is_empty());
        assert!(
            unread
                .errors
                .iter()
                .all(|item| matches!(item.failure, Failure::MissingToken(_)))
        );
    }

    #[test]
    fn claude_events_classify_only_current_actionable_states() {
        let value = json!({ "data": [
            {"type":"session.status_idle","stop_reason":{"type":"end_turn"}},
            {"type":"session.status_running"},
            {"type":"session.error"}
        ] });
        assert_eq!(detail_state(State::Idle, &value), State::Done);
        assert_eq!(
            detail_state(
                State::Closed,
                &json!({ "data":[
                    {"type":"session.status_terminated"}, {"type":"session.error"}
                ]})
            ),
            State::Error,
        );
        assert_eq!(
            detail_state(
                State::Idle,
                &json!({ "data":[{"type":"session.status_idle","stop_reason":{"type":"end_turn"}}] })
            ),
            State::Idle,
        );
    }
}
