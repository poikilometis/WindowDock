use std::{path::Path, process::Command, time::Duration};

use serde_json::Value;
use url::Url;

use crate::{
    GitRepository,
    git::{bounded_output, find_program},
    issue::{IssueLink, IssueProvider, https_link, parse_issue_link, valid_github_name},
    models::is_commit_id,
};

const CLI_TIME: Duration = Duration::from_secs(15);
const CLI_LIMIT: usize = 256 * 1024;
const HEAD_FIELDS: &str = "number,state,headRefOid,headRefName,headRepository,headRepositoryOwner";
const PR_FIELDS: &str = "number,title,url,headRefOid,headRefName,headRepository,headRepositoryOwner,reviewDecision,statusCheckRollup";

#[derive(Clone, Debug)]
pub struct IssueInfo {
    pub title: String,
    pub url: Url,
    pub suggested_branch: Option<String>,
}

#[derive(Clone, Debug)]
pub struct TaskCheck {
    pub name: String,
    pub state: String,
    pub url: Option<Url>,
}

impl TaskCheck {
    pub fn status_key(&self) -> &'static str {
        match self.state.as_str() {
            "FAILURE" | "ERROR" | "TIMED_OUT" | "ACTION_REQUIRED" | "STARTUP_FAILURE" => {
                "TaskFlow.Failed"
            }
            "SUCCESS" | "NEUTRAL" | "SKIPPED" => "TaskFlow.Passed",
            "CANCELLED" | "STALE" => "TaskFlow.CancelledCheck",
            _ => "TaskFlow.Pending",
        }
    }
}

#[derive(Clone, Debug)]
pub struct PullRequest {
    pub number: u32,
    pub title: String,
    pub url: Url,
    pub head: String,
    pub review: String,
    pub checks: Vec<TaskCheck>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TaskServiceError {
    GitHubUnavailable,
    GitHubCliMissing,
    GitHubCliFailed(Option<i32>),
    PullRequestMismatch,
    NoPullRequest,
    LinearTokenRequired,
    LinearFailed(u32),
    TimedOut,
    Unavailable,
    IssueNotFound,
    OutputTooLarge,
}

impl TaskServiceError {
    pub fn locale_key(self) -> (&'static str, Option<String>) {
        match self {
            Self::GitHubUnavailable => ("TaskFlow.GitHubUnavailable", None),
            Self::GitHubCliMissing => ("TaskFlow.GitHubCliMissing", None),
            Self::GitHubCliFailed(code) => {
                ("TaskFlow.GitHubError", code.map(|code| code.to_string()))
            }
            Self::PullRequestMismatch => ("TaskFlow.PullRequestMismatch", None),
            Self::NoPullRequest => ("TaskFlow.NoPullRequest", None),
            Self::LinearTokenRequired => ("TaskFlow.LinearTokenRequired", None),
            Self::LinearFailed(status) => ("TaskFlow.LinearFailure", Some(status.to_string())),
            Self::TimedOut => ("TaskFlow.ToolTimeout", None),
            Self::IssueNotFound => ("TaskFlow.IssueNotFound", None),
            Self::OutputTooLarge => ("TaskFlow.OutputTooLarge", None),
            Self::Unavailable => ("AgentServices.Unavailable", None),
        }
    }
}

pub fn lookup_issue(
    issue: &IssueLink,
    repository: &Path,
    linear_token: Option<&str>,
) -> Result<IssueInfo, TaskServiceError> {
    // Validate the public type again before passing its scope to any service.
    let issue = parse_issue_link(issue.url.as_str()).ok_or(TaskServiceError::IssueNotFound)?;
    match issue.provider {
        IssueProvider::GitHub => {
            let slug = format!("github.com/{}", issue.scope);
            let response = github(
                repository,
                &[
                    "issue",
                    "view",
                    "--repo",
                    &slug,
                    "--json",
                    "title,url",
                    "--",
                    &issue.id,
                ],
            )?;
            parse_issue_details(&issue, &response)
        }
        IssueProvider::Linear => lookup_linear(&issue, linear_token),
    }
}

pub fn pull_request(repository: &GitRepository) -> Result<PullRequest, TaskServiceError> {
    let slug = repository
        .github_repository
        .as_deref()
        .filter(|slug| {
            slug.split_once('/')
                .is_some_and(|(owner, name)| valid_github_name(owner) && valid_github_name(name))
        })
        .ok_or(TaskServiceError::GitHubUnavailable)?;
    if repository.branch == "HEAD"
        || repository.branch.is_empty()
        || !is_commit_id(&repository.head)
    {
        return Err(TaskServiceError::GitHubUnavailable);
    }
    let mut target = slug.to_owned();
    let mut number = pr_number(repository, slug, &target)?;
    if number.is_none()
        && let Some(upstream) = repository.github_remote("upstream")
        && !upstream.eq_ignore_ascii_case(slug)
    {
        target = upstream;
        number = pr_number(repository, slug, &target)?;
    }
    let number = number.ok_or(TaskServiceError::NoPullRequest)?;
    let response = github(
        &repository.root,
        &[
            "pr",
            "view",
            "--repo",
            &format!("github.com/{target}"),
            "--json",
            PR_FIELDS,
            "--",
            &number.to_string(),
        ],
    )?;
    parse_pr(&response, number, slug, &target, &repository.branch)
}

fn pr_number(
    repository: &GitRepository,
    slug: &str,
    target: &str,
) -> Result<Option<u32>, TaskServiceError> {
    let response = github(
        &repository.root,
        &[
            "pr",
            "list",
            "--repo",
            &format!("github.com/{target}"),
            &format!("--head={}", repository.branch),
            "--state",
            "all",
            "--limit",
            "30",
            "--json",
            HEAD_FIELDS,
        ],
    )?;
    Ok(select_pr(
        &response,
        slug,
        &repository.branch,
        &repository.head,
    ))
}

fn select_pr(response: &Value, slug: &str, branch: &str, head: &str) -> Option<u32> {
    response
        .as_array()?
        .iter()
        .filter_map(|pull| {
            if !matches_branch(pull, slug, branch) {
                return None;
            }
            let open = text(pull, "state") == "OPEN";
            let current = text(pull, "headRefOid").eq_ignore_ascii_case(head);
            Some((open, current, number(pull)?))
        })
        .max()
        .map(|(_, _, number)| number)
}

fn matches_branch(root: &Value, slug: &str, branch: &str) -> bool {
    let owner = text(&root["headRepositoryOwner"], "login");
    let repository = text(&root["headRepository"], "name");
    let target = format!("{owner}/{repository}");
    target.eq_ignore_ascii_case(slug) && text(root, "headRefName") == branch
}

fn parse_pr(
    root: &Value,
    expected: u32,
    slug: &str,
    target: &str,
    branch: &str,
) -> Result<PullRequest, TaskServiceError> {
    let head = text(root, "headRefOid");
    let url = https_link(text(root, "url"))
        .filter(|url| {
            url.host_str() == Some("github.com")
                && url.port().is_none()
                && url
                    .path()
                    .trim_end_matches('/')
                    .eq_ignore_ascii_case(&format!("/{target}/pull/{expected}"))
        })
        .ok_or(TaskServiceError::PullRequestMismatch)?;
    if !matches_branch(root, slug, branch) || number(root) != Some(expected) || !is_commit_id(head)
    {
        return Err(TaskServiceError::PullRequestMismatch);
    }
    let checks = root["statusCheckRollup"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let name = first_text(item, &["name", "context"])?;
            Some(TaskCheck {
                name: name.to_owned(),
                state: first_text(item, &["conclusion", "state", "status"])
                    .unwrap_or_default()
                    .into(),
                url: https_link(text(item, "detailsUrl"))
                    .or_else(|| https_link(text(item, "targetUrl"))),
            })
        })
        .collect();
    Ok(PullRequest {
        number: expected,
        title: text(root, "title").to_owned(),
        head: head.to_owned(),
        url,
        checks,
        review: text(root, "reviewDecision").to_owned(),
    })
}

fn github(directory: &Path, args: &[&str]) -> Result<Value, TaskServiceError> {
    let executable = find_program("gh").ok_or(TaskServiceError::GitHubCliMissing)?;
    let mut command = Command::new(executable);
    command.current_dir(directory).args(args);
    for variable in [
        "GH_HOST",
        "GH_REPO",
        "GH_BROWSER",
        "GH_DEBUG",
        "DEBUG",
        "WINDOWDOCK_LINEAR_API_KEY",
        "WINDOWDOCK_GITHUB_AGENT_TOKEN",
        "ANTHROPIC_API_KEY",
    ] {
        command.env_remove(variable);
    }
    command
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("GIT_TERMINAL_PROMPT", "0");
    let result = bounded_output(&mut command, CLI_LIMIT, CLI_TIME).map_err(classify_io)?;
    if !result.status.success() {
        return Err(TaskServiceError::GitHubCliFailed(result.status.code()));
    }
    if result.truncated {
        return Err(TaskServiceError::OutputTooLarge);
    }
    serde_json::from_slice(&result.stdout).map_err(|_| TaskServiceError::Unavailable)
}

#[cfg(windows)]
fn lookup_linear(issue: &IssueLink, key: Option<&str>) -> Result<IssueInfo, TaskServiceError> {
    use std::time::Instant;
    use windowdock_http::{Method, Proxy, bounded_read, request};

    const LIMIT: usize = 128 * 1024;
    let environment = std::env::var("WINDOWDOCK_LINEAR_API_KEY").ok();
    let token = key
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .or(environment.as_deref().map(str::trim))
        .filter(|text| {
            !text.is_empty()
                && text.len() <= 1024
                && text.bytes().all(|byte| (33..=126).contains(&byte))
        })
        .ok_or(TaskServiceError::LinearTokenRequired)?;
    let body = serde_json::to_vec(&serde_json::json!({
        "query": "query Task($id: String!) { issue(id: $id) { title url gitBranchName } }",
        "variables": { "id": issue.id }
    }))
    .map_err(|_| TaskServiceError::Unavailable)?;
    let endpoint = Url::parse("https://api.linear.app/graphql").expect("fixed Linear endpoint");
    let response = request(
        &endpoint,
        Proxy::Configured,
        Method::Post,
        &[
            ("Authorization", token),
            ("Content-Type", "application/json"),
        ],
        &body,
        Instant::now() + CLI_TIME,
    )
    .map_err(classify_io)?;
    let status = response
        .status()
        .map_err(|_| TaskServiceError::Unavailable)?;
    if !(200..300).contains(&status) {
        return Err(TaskServiceError::LinearFailed(status));
    }
    if response
        .content_length()
        .map_err(|_| TaskServiceError::Unavailable)?
        .is_some_and(|length| length > LIMIT as u64)
    {
        return Err(TaskServiceError::OutputTooLarge);
    }
    let body = bounded_read(response, LIMIT).map_err(classify_io)?;
    let json = serde_json::from_slice(&body).map_err(|_| TaskServiceError::Unavailable)?;
    parse_linear_issue(issue, &json)
}

#[cfg(not(windows))]
fn lookup_linear(_issue: &IssueLink, _key: Option<&str>) -> Result<IssueInfo, TaskServiceError> {
    Err(TaskServiceError::Unavailable)
}

#[cfg(any(windows, test))]
fn parse_linear_issue(issue: &IssueLink, json: &Value) -> Result<IssueInfo, TaskServiceError> {
    if json["errors"]
        .as_array()
        .is_some_and(|errors| !errors.is_empty())
    {
        return Err(TaskServiceError::IssueNotFound);
    }
    parse_issue_details(issue, &json["data"]["issue"])
}

fn parse_issue_details(issue: &IssueLink, value: &Value) -> Result<IssueInfo, TaskServiceError> {
    let canonical = parse_issue_link(text(value, "url"))
        .filter(|candidate| {
            issue.provider == candidate.provider
                && issue.scope.eq_ignore_ascii_case(&candidate.scope)
                && issue.id.eq_ignore_ascii_case(&candidate.id)
        })
        .ok_or(TaskServiceError::IssueNotFound)?;
    let title = text(value, "title").trim();
    if title.is_empty() {
        return Err(TaskServiceError::IssueNotFound);
    }
    Ok(IssueInfo {
        title: title.chars().take(500).collect(),
        url: canonical.url,
        suggested_branch: first_text(value, &["gitBranchName"]).map(str::to_owned),
    })
}

fn number(node: &Value) -> Option<u32> {
    u32::try_from(node["number"].as_u64()?)
        .ok()
        .filter(|number| *number > 0)
}

fn text<'a>(node: &'a Value, key: &str) -> &'a str {
    node.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn classify_io(error: std::io::Error) -> TaskServiceError {
    if error.kind() == std::io::ErrorKind::TimedOut || error.raw_os_error() == Some(12002) {
        TaskServiceError::TimedOut
    } else {
        TaskServiceError::Unavailable
    }
}

fn first_text<'a>(node: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .map(|key| text(node, key))
        .find(|text| !text.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const HEAD: &str = "1111111111111111111111111111111111111111";

    fn pr(owner: &str, branch: &str, state: &str, number: u32) -> Value {
        json!({
            "number": number,
            "state": state,
            "headRefOid": HEAD,
            "headRefName": branch,
            "headRepositoryOwner": { "login": owner },
            "headRepository": { "name": "agent" },
            "url": format!("https://github.com/upstream/agent/pull/{number}"),
            "title": "Task check",
            "reviewDecision": "REVIEW_REQUIRED",
            "statusCheckRollup": [{
                "name": "Windows",
                "conclusion": "TIMED_OUT",
                "detailsUrl": "https://github.com/upstream/agent/actions/runs/99"
            }, {
                "context": "Lint",
                "state": "SUCCESS",
                "targetUrl": "javascript:alert(42)"
            }]
        })
    }

    #[test]
    fn review_chooses_matching_open_fork_and_checks_response_scope() {
        let response = json!([
            pr("Alice", "task/test", "CLOSED", 26),
            pr("Bob", "task/test", "OPEN", 30),
            pr("Alice", "task/TEST", "OPEN", 35),
            pr("Alice", "task/test", "OPEN", 10)
        ]);
        assert_eq!(
            select_pr(&response, "alice/agent", "task/test", HEAD),
            Some(10)
        );
        let review = parse_pr(
            &response[3],
            10,
            "alice/agent",
            "upstream/agent",
            "task/test",
        )
        .unwrap();
        assert_eq!(review.number, 10);
        assert_eq!(review.checks[0].status_key(), "TaskFlow.Failed");
        assert!(review.checks[0].url.is_some());
        assert!(review.checks[1].url.is_none());
        assert_eq!(
            parse_pr(
                &response[3],
                10,
                "alice/agent",
                "unrelated/agent",
                "task/test"
            )
            .unwrap_err(),
            TaskServiceError::PullRequestMismatch
        );
    }

    #[test]
    fn linear_rejects_mismatched_issue_context_and_graphql_errors() {
        let issue = parse_issue_link("https://linear.app/team/issue/TOOL-12").unwrap();
        let payload = json!({"data":{"issue":{
            "title":"Implement issue",
            "url":"https://linear.app/team/issue/TOOL-12/implement-issue",
            "gitBranchName":"team/tool-12"
        }}});
        assert_eq!(
            parse_linear_issue(&issue, &payload)
                .unwrap()
                .suggested_branch
                .as_deref(),
            Some("team/tool-12")
        );
        let mut wrong_team = payload.clone();
        wrong_team["data"]["issue"]["url"] = json!("https://linear.app/unrelated/issue/TOOL-12");
        assert_eq!(
            parse_linear_issue(&issue, &wrong_team).unwrap_err(),
            TaskServiceError::IssueNotFound
        );
        let mut errors = payload;
        errors["errors"] = json!([{"message":"private response"}]);
        assert_eq!(
            parse_linear_issue(&issue, &errors).unwrap_err(),
            TaskServiceError::IssueNotFound
        );
    }
}
