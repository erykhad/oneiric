//! A repository's open pull requests and issues a page at a time, for the
//! list under a client's threads (ADR 0032).
//!
//! GitHub hands each page out with a cursor to where it ends, so a
//! repository with thousands of them is never read whole: a read asks for
//! the first few of each, and more only from the last page's cursor. Both
//! are ordered by when they were opened, newest first, which never
//! changes, so a page read later goes on where the last one ended even if
//! some were opened or closed meanwhile.
//!
//! One query reads both, the values as variables. It costs one point of
//! the user's budget for a page of each, two for a hundred of each
//! (checked against GitHub when it was written).

use serde::Deserialize;

use crate::pulls::QueryError;
use crate::remote::Repo;
use crate::run::Gh;
use crate::thread_pulls::{
    Count, GraphqlError, PullSummary, SUMMARY_FRAGMENT, SummaryNode, first_error,
};
use crate::time::timestamp_ms;

/// The most of a kind GitHub gives in one page.
pub const MAX_PAGE: usize = 100;

/// Which of a kind to read: the first `first` (at most [`MAX_PAGE`]), or
/// those after an earlier page's [`Page::next`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageOf {
    pub first: usize,
    pub after: Option<String>,
}

/// A page of a repository's open pull requests or issues.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page<T> {
    /// Newest first.
    pub items: Vec<T>,
    /// How many are open in all.
    pub total: u32,
    /// Where the next page starts; `None` when this is the last.
    pub next: Option<String>,
}

/// An open issue, as a list row shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenIssue {
    pub number: u64,
    pub title: String,
    pub url: String,
    /// When it was opened, in milliseconds since the Unix epoch.
    pub created_at_ms: Option<u64>,
}

/// What [`open_items`] read of each kind it was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenItems {
    pub pulls: Option<Page<PullSummary>>,
    pub issues: Option<Page<OpenIssue>>,
}

/// `repo`'s open pull requests and issues: the page asked for of each, in
/// one query; a kind not asked for is not read.
pub async fn open_items(
    gh: &dyn Gh,
    repo: &Repo,
    pulls: Option<&PageOf>,
    issues: Option<&PageOf>,
) -> Result<OpenItems, QueryError> {
    if pulls.is_none() && issues.is_none() {
        return Ok(OpenItems {
            pulls: None,
            issues: None,
        });
    }
    let ran = gh.run(args(repo, pulls, issues)).await?;
    read(&ran.stdout).map_err(|reason| {
        // Its first line: the rest is advice for a terminal.
        let said = ran.stderr.lines().map(str::trim).find(|l| !l.is_empty());
        QueryError::Failed(said.map_or(reason, str::to_owned))
    })
}

/// The kinds' aliases in the query, which its variables start with too.
const PULLS: &str = "pulls";
const ISSUES: &str = "issues";

fn query(pulls: bool, issues: bool) -> String {
    let mut variables = String::new();
    let mut fields = String::new();
    let mut ask = |alias: &str, field: &str, nodes: &str| {
        variables.push_str(&format!(", ${alias}First: Int!, ${alias}After: String"));
        fields.push_str(&format!(
            "{alias}: {field}(states: OPEN, first: ${alias}First, after: ${alias}After, \
             orderBy: {{field: CREATED_AT, direction: DESC}}) {{ totalCount \
             pageInfo {{ hasNextPage endCursor }} nodes {{ {nodes} }} }} "
        ));
    };
    if pulls {
        ask(PULLS, "pullRequests", "...summary");
    }
    if issues {
        ask(ISSUES, "issues", "number title url createdAt");
    }
    // GitHub refuses a query with a fragment nothing uses.
    let fragment = if pulls { SUMMARY_FRAGMENT } else { "" };
    format!(
        "query($o: String!, $n: String!{variables}) {{ rateLimit {{ cost remaining resetAt }} \
         repository(owner: $o, name: $n) {{ {fields}}} }} {fragment}"
    )
}

/// `gh`'s arguments: the query, then the values, strings as raw fields and
/// counts as numbers (`-F`).
fn args(repo: &Repo, pulls: Option<&PageOf>, issues: Option<&PageOf>) -> Vec<String> {
    let mut args = vec![
        "api".into(),
        "graphql".into(),
        "-f".into(),
        format!("query={}", query(pulls.is_some(), issues.is_some())),
        "-f".into(),
        format!("o={}", repo.owner),
        "-f".into(),
        format!("n={}", repo.name),
    ];
    for (alias, page) in [(PULLS, pulls), (ISSUES, issues)] {
        let Some(page) = page else { continue };
        let first = page.first.clamp(1, MAX_PAGE);
        args.extend(["-F".into(), format!("{alias}First={first}")]);
        if let Some(after) = &page.after {
            args.extend(["-f".into(), format!("{alias}After={after}")]);
        }
    }
    args
}

fn read(stdout: &str) -> Result<OpenItems, String> {
    let answer: Answer = serde_json::from_str(stdout.trim())
        .map_err(|err| format!("GitHub's answer could not be read: {err}"))?;
    let Some(repository) = answer.data.and_then(|data| data.repository) else {
        return Err(first_error(answer.errors));
    };
    Ok(OpenItems {
        pulls: repository
            .pulls
            .map(|pulls| pulls.into_page(SummaryNode::into_summary)),
        issues: repository.issues.map(|issues| {
            issues.into_page(|issue| OpenIssue {
                number: issue.number,
                title: issue.title,
                url: issue.url,
                created_at_ms: issue.created_at.as_deref().and_then(timestamp_ms),
            })
        }),
    })
}

#[derive(Deserialize)]
struct Answer {
    data: Option<Data>,
    #[serde(default)]
    errors: Vec<GraphqlError>,
}

#[derive(Deserialize)]
struct Data {
    repository: Option<Repository>,
}

#[derive(Deserialize)]
struct Repository {
    pulls: Option<Connection<SummaryNode>>,
    issues: Option<Connection<IssueNode>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Connection<T> {
    #[serde(flatten)]
    count: Count,
    page_info: PageInfo,
    nodes: Vec<Option<T>>,
}

impl<T> Connection<T> {
    fn into_page<U>(self, item: impl Fn(T) -> U) -> Page<U> {
        Page {
            items: self.nodes.into_iter().flatten().map(item).collect(),
            total: self.count.total_count,
            next: self
                .page_info
                .end_cursor
                .filter(|_| self.page_info.has_next_page),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    has_next_page: bool,
    end_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IssueNode {
    number: u64,
    title: String,
    url: String,
    created_at: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn first(first: usize) -> PageOf {
        PageOf { first, after: None }
    }

    #[test]
    fn a_page_is_asked_for_by_its_cursor_with_the_values_as_variables() {
        let repo = Repo::new("acme", "web");
        let next = PageOf {
            first: 10,
            after: Some("Y3Vyc29yOnYyOpK0".into()),
        };
        let args = args(&repo, None, Some(&next));
        let text = &args[3];
        assert!(text.contains("issues: issues(states: OPEN, first: $issuesFirst"));
        assert!(!text.contains("pullRequests"), "only what was asked for");
        assert!(!text.contains("fragment"), "GitHub refuses an unused one");
        assert!(!text.contains("acme"), "values stay out of the text");
        assert_eq!(
            args[4..],
            [
                "-f",
                "o=acme",
                "-f",
                "n=web",
                "-F",
                "issuesFirst=10",
                "-f",
                "issuesAfter=Y3Vyc29yOnYyOpK0",
            ]
        );
    }

    #[test]
    fn a_page_is_never_larger_than_github_gives() {
        let args = args(&Repo::new("acme", "web"), Some(&first(400)), None);
        assert!(args.contains(&"pullsFirst=100".to_owned()));
    }

    /// Recorded from GitHub through gh with this query (two of each): no
    /// open pull request, and the first two of five issues.
    #[test]
    fn a_page_says_how_many_there_are_and_where_the_next_starts() {
        let read = read(include_str!("../fixtures/graphql-open-items.json")).unwrap();
        assert_eq!(
            read.pulls,
            Some(Page {
                items: Vec::new(),
                total: 0,
                next: None
            })
        );
        let issues = read.issues.unwrap();
        assert_eq!(issues.total, 5);
        assert_eq!(
            issues.next.as_deref(),
            Some("Y3Vyc29yOnYyOpK0MjAyNi0xMi0xOFQwMToyOTowMFrPAAAAAaa5c-Y=")
        );
        let numbers: Vec<u64> = issues.items.iter().map(|issue| issue.number).collect();
        assert_eq!(numbers, [78, 25]);
        assert!(issues.items[0].created_at_ms > issues.items[1].created_at_ms);
    }

    #[tokio::test]
    async fn pages_follow_one_another_to_the_last() {
        let gh = crate::testing::FakeGh::signed_in("octocat");
        for number in 1..=5 {
            gh.add_issue("acme", "web", issue(number));
        }
        let repo = Repo::new("acme", "web");
        let mut page = first(2);
        let mut seen = Vec::new();
        loop {
            let read = open_items(&gh, &repo, None, Some(&page)).await.unwrap();
            assert_eq!(read.pulls, None);
            let issues = read.issues.unwrap();
            assert_eq!(issues.total, 5);
            seen.push(issues.items.iter().map(|i| i.number).collect::<Vec<_>>());
            match issues.next {
                Some(next) => page.after = Some(next),
                None => break,
            }
        }
        assert_eq!(seen, [vec![5, 4], vec![3, 2], vec![1]]);
    }

    #[tokio::test]
    async fn a_failed_read_says_the_first_line_gh_printed() {
        let gh = crate::testing::FakeGh::signed_in("octocat");
        gh.set_failing(Some("error connecting to api.github.com\ncheck it\n"));
        let err = open_items(&gh, &Repo::new("acme", "web"), Some(&first(2)), None)
            .await
            .unwrap_err();
        assert_eq!(err.to_string(), "error connecting to api.github.com");
    }

    fn issue(number: u64) -> crate::start::IssueText {
        crate::start::IssueText {
            number,
            title: format!("Issue {number}"),
            url: format!("https://github.com/acme/web/issues/{number}"),
            body: String::new(),
        }
    }
}
