use url::Url;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IssueProvider {
    GitHub,
    Linear,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IssueLink {
    pub provider: IssueProvider,
    pub scope: String,
    pub id: String,
    pub url: Url,
}

pub fn parse_issue_link(text: &str) -> Option<IssueLink> {
    let url = https_link(text.trim())?;
    let parts: Vec<_> = url
        .path()
        .trim_end_matches('/')
        .strip_prefix('/')?
        .split('/')
        .collect();
    let (provider, scope, id) = match (url.host_str()?, parts.as_slice()) {
        ("github.com", [owner, repository, "issues", number])
            if url.port().is_none()
                && valid_github_name(owner)
                && valid_github_name(repository) =>
        {
            let id = number
                .parse::<u32>()
                .ok()
                .filter(|id| *id != 0)?
                .to_string();
            (IssueProvider::GitHub, format!("{owner}/{repository}"), id)
        }
        ("linear.app", [workspace, "issue", id] | [workspace, "issue", id, _])
            if url.port().is_none() && valid_github_name(workspace) && linear_id(id) =>
        {
            (
                IssueProvider::Linear,
                (*workspace).to_owned(),
                (*id).to_owned(),
            )
        }
        _ => return None,
    };
    Some(IssueLink {
        provider,
        scope,
        id,
        url,
    })
}

pub(crate) fn https_link(text: &str) -> Option<Url> {
    if text.is_empty() || text.len() > 2048 || text.chars().any(|unit| unit.is_control()) {
        return None;
    }
    let url = Url::parse(text).ok()?;
    (url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.host_str().is_some())
    .then_some(url)
}

pub(crate) fn valid_github_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..")
        && name.len() <= 100
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

fn linear_id(id: &str) -> bool {
    id.len() <= 96
        && id.rsplit_once('-').is_some_and(|(team, number)| {
            !team.is_empty()
                && team
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                && !number.is_empty()
                && number.bytes().all(|byte| byte.is_ascii_digit())
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_scopes_and_issue_ids_are_checked() {
        let github =
            parse_issue_link("https://GitHub.com/owner/agent-tools/issues/0099#example").unwrap();
        assert_eq!(github.scope, "owner/agent-tools");
        assert_eq!(github.id, "99");
        let linear = parse_issue_link("https://linear.app/team/issue/TOOL-12/some-title").unwrap();
        assert_eq!(
            (linear.provider, linear.id.as_str()),
            (IssueProvider::Linear, "TOOL-12")
        );
        for invalid in [
            "http://github.com/x/y/issues/1",
            "https://github.com.attacker.test/x/y/issues/1",
            "https://user:other@github.com/x/y/issues/1",
            "https://github.com:1234/x/y/issues/1",
            "https://github.com/x/y/pull/1",
            "https://github.com/x/y/issues/0",
            "https://linear.app/team/issue/ONLY",
        ] {
            assert!(parse_issue_link(invalid).is_none(), "{invalid}");
        }
    }
}
