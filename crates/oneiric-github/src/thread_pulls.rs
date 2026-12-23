//! A thread's pull requests, as the Pull requests panel lists them: those
//! opened from the branches the thread works on, open, closed and merged,
//! read on demand for the one thread shown (ADR 0023).
//!
//! One query answers it, one `pullRequests(headRefName:)` field per
//! branch (`h0`, `h1`, …), the names as variables. It costs one point
//! (checked against GitHub when it was written), and is asked only while
//! the panel is open. Nobody else's pull requests are asked for: a stack a
//! pull request sits in is part of that pull request's own overview.

use std::collections::BTreeSet;

use serde::Deserialize;

use crate::pulls::{Checks, PrState, QueryError, Review};
use crate::remote::Repo;
use crate::run::Gh;
use crate::time::timestamp_ms;

/// How many of each branch's pull requests, newest first, are listed.
const PULLS_PER_BRANCH: usize = 10;

/// A pull request as a list row shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullSummary {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub state: PrState,
    /// Its author's login; `None` for a deleted account.
    pub author: Option<String>,
    /// When it was opened, in milliseconds since the Unix epoch.
    pub created_at_ms: Option<u64>,
    pub review: Option<Review>,
    /// Its head commit's checks, rolled up; `None` with no checks.
    pub checks: Option<Checks>,
    /// How many of those checks failed.
    pub failing_checks: u32,
    /// How many comments its conversation has.
    pub comments: u32,
    pub base_branch: String,
    pub head_branch: String,
}

/// The pull requests opened from `branches` of `repo`, newest first.
/// `current` is the branch checked out now, if any: one opened from the
/// repository's default branch is listed only while that is checked out,
/// since every branch starts there.
pub async fn thread_pull_requests(
    gh: &dyn Gh,
    repo: &Repo,
    branches: &[String],
    current: Option<&str>,
) -> Result<Vec<PullSummary>, QueryError> {
    if branches.is_empty() {
        return Ok(Vec::new());
    }
    let ran = gh.run(args(repo, branches)).await?;
    read(&ran.stdout, current).map_err(|reason| {
        let said = ran.stderr.trim();
        QueryError::Failed(if said.is_empty() {
            reason
        } else {
            said.to_owned()
        })
    })
}

fn query(branches: usize) -> String {
    let variables: String = (0..branches).map(|i| format!(", $h{i}: String!")).collect();
    let fields: String = (0..branches)
        .map(|i| {
            format!(
                "h{i}: pullRequests(headRefName: $h{i}, first: {PULLS_PER_BRANCH}, \
                 orderBy: {{field: CREATED_AT, direction: DESC}}) {{ nodes {{ ...summary }} }} "
            )
        })
        .collect();
    format!(
        "query($o: String!, $n: String!{variables}) {{ rateLimit {{ cost remaining resetAt }} \
         repository(owner: $o, name: $n) {{ defaultBranchRef {{ name }} {fields}}} }} \
         {SUMMARY_FRAGMENT}"
    )
}

/// What a list row needs of a pull request.
pub(crate) const SUMMARY_FRAGMENT: &str = "fragment summary on PullRequest { number title url state isDraft createdAt \
     author { login } reviewDecision baseRefName headRefName isCrossRepository comments { totalCount } \
     commits(last: 1) { nodes { commit { statusCheckRollup { state contexts(first: 0) { \
     checkRunCountsByState { state count } statusContextCountsByState { state count } } } } } } }";

/// `gh`'s arguments: the query, then the values as raw string fields.
fn args(repo: &Repo, branches: &[String]) -> Vec<String> {
    let mut args = vec![
        "api".into(),
        "graphql".into(),
        "-f".into(),
        format!("query={}", query(branches.len())),
        "-f".into(),
        format!("o={}", repo.owner),
        "-f".into(),
        format!("n={}", repo.name),
    ];
    for (i, branch) in branches.iter().enumerate() {
        args.extend(["-f".into(), format!("h{i}={branch}")]);
    }
    args
}

/// The pull requests in GitHub's answer `stdout`, newest first. One from
/// a fork that uses the same branch name is not the thread's.
fn read(stdout: &str, current: Option<&str>) -> Result<Vec<PullSummary>, String> {
    let answer: Answer = serde_json::from_str(stdout.trim())
        .map_err(|err| format!("GitHub's answer could not be read: {err}"))?;
    let Some(repository) = answer.data.and_then(|data| data.repository) else {
        return Err(first_error(answer.errors));
    };
    let default_branch = repository.default_branch_ref.map(|branch| branch.name);
    let mut seen = BTreeSet::new();
    let mut pulls: Vec<PullSummary> = repository
        .branches
        .into_values()
        .flat_map(|branch| branch.nodes)
        .flatten()
        .filter(|node| !node.is_cross_repository)
        .filter(|node| {
            Some(&node.head_ref_name) != default_branch.as_ref()
                || current == Some(node.head_ref_name.as_str())
        })
        .filter(|node| seen.insert(node.number))
        .map(SummaryNode::into_summary)
        .collect();
    pulls.sort_by_key(|pull| std::cmp::Reverse(pull.number));
    Ok(pulls)
}

pub(crate) fn first_error(errors: Vec<GraphqlError>) -> String {
    errors
        .into_iter()
        .map(|error| error.message)
        .next()
        .unwrap_or_else(|| "GitHub answered with no data".to_owned())
}

#[derive(Deserialize)]
struct Answer {
    data: Option<Data>,
    #[serde(default)]
    errors: Vec<GraphqlError>,
}

#[derive(Deserialize)]
pub(crate) struct GraphqlError {
    pub(crate) message: String,
}

#[derive(Deserialize)]
struct Data {
    repository: Option<Repository>,
}

#[derive(Deserialize)]
struct Repository {
    #[serde(rename = "defaultBranchRef")]
    default_branch_ref: Option<BranchRef>,
    /// `h0`, `h1`, …
    #[serde(flatten)]
    branches: std::collections::BTreeMap<String, Connection>,
}

#[derive(Deserialize)]
pub(crate) struct BranchRef {
    pub(crate) name: String,
}

#[derive(Deserialize)]
struct Connection {
    #[serde(default)]
    nodes: Vec<Option<SummaryNode>>,
}

#[derive(Deserialize)]
pub(crate) struct Login {
    pub(crate) login: String,
}

#[derive(Deserialize)]
pub(crate) struct Count {
    #[serde(rename = "totalCount")]
    pub(crate) total_count: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SummaryNode {
    number: u64,
    title: String,
    url: String,
    state: String,
    #[serde(default)]
    is_draft: bool,
    created_at: Option<String>,
    author: Option<Login>,
    review_decision: Option<String>,
    base_ref_name: String,
    head_ref_name: String,
    #[serde(default)]
    is_cross_repository: bool,
    comments: Option<Count>,
    commits: Option<Commits>,
}

#[derive(Deserialize)]
struct Commits {
    #[serde(default)]
    nodes: Vec<Option<CommitNode>>,
}

#[derive(Deserialize)]
struct CommitNode {
    commit: Option<Commit>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Commit {
    status_check_rollup: Option<Rollup>,
}

#[derive(Deserialize)]
struct Rollup {
    state: String,
    contexts: Option<Contexts>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Contexts {
    #[serde(default)]
    check_run_counts_by_state: Vec<StateCount>,
    #[serde(default)]
    status_context_counts_by_state: Vec<StateCount>,
}

#[derive(Deserialize)]
struct StateCount {
    state: String,
    count: u32,
}

impl SummaryNode {
    pub(crate) fn into_summary(self) -> PullSummary {
        let rollup = self
            .commits
            .and_then(|commits| commits.nodes.into_iter().flatten().next())
            .and_then(|node| node.commit)
            .and_then(|commit| commit.status_check_rollup);
        let failing_checks = rollup
            .as_ref()
            .and_then(|rollup| rollup.contexts.as_ref())
            .map_or(0, |contexts| {
                let runs: u32 = contexts
                    .check_run_counts_by_state
                    .iter()
                    .filter(|count| check_run_failed(&count.state))
                    .map(|count| count.count)
                    .sum();
                let statuses: u32 = contexts
                    .status_context_counts_by_state
                    .iter()
                    .filter(|count| matches!(count.state.as_str(), "FAILURE" | "ERROR"))
                    .map(|count| count.count)
                    .sum();
                runs + statuses
            });
        PullSummary {
            number: self.number,
            title: self.title,
            url: self.url,
            state: pr_state(&self.state, self.is_draft),
            author: self.author.map(|author| author.login),
            created_at_ms: self.created_at.as_deref().and_then(timestamp_ms),
            review: review(self.review_decision.as_deref()),
            checks: rollup.as_ref().and_then(|rollup| checks(&rollup.state)),
            failing_checks,
            comments: self.comments.map_or(0, |comments| comments.total_count),
            base_branch: self.base_ref_name,
            head_branch: self.head_ref_name,
        }
    }
}

/// A check run's state (`CheckRunState`) that counts against the pull
/// request.
fn check_run_failed(state: &str) -> bool {
    matches!(
        state,
        "FAILURE" | "TIMED_OUT" | "STARTUP_FAILURE" | "CANCELLED" | "ACTION_REQUIRED"
    )
}

pub(crate) fn pr_state(state: &str, draft: bool) -> PrState {
    match (state, draft) {
        ("MERGED", _) => PrState::Merged,
        ("CLOSED", _) => PrState::Closed,
        (_, true) => PrState::Draft,
        _ => PrState::Open,
    }
}

pub(crate) fn review(decision: Option<&str>) -> Option<Review> {
    match decision {
        Some("APPROVED") => Some(Review::Approved),
        Some("CHANGES_REQUESTED") => Some(Review::ChangesRequested),
        Some("REVIEW_REQUIRED") => Some(Review::ReviewRequired),
        _ => None,
    }
}

pub(crate) fn checks(rollup: &str) -> Option<Checks> {
    match rollup {
        "SUCCESS" => Some(Checks::Passing),
        "FAILURE" | "ERROR" => Some(Checks::Failing),
        "PENDING" | "EXPECTED" => Some(Checks::Pending),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Recorded from GitHub through gh 2.106.0 with this query's shape for
    /// branches `t3/pr-panel` and `t3/git-button` of erykhad/oneiric
    /// (2026-12-21).
    const RECORDED: &str = include_str!("../fixtures/graphql-thread-pull-requests.json");

    #[test]
    fn the_values_go_in_as_variables() {
        let args = args(
            &Repo::new("octo", "app"),
            &["eng-412".into(), "eng-410".into()],
        );
        assert!(
            args[3]
                .starts_with("query=query($o: String!, $n: String!, $h0: String!, $h1: String!)")
        );
        assert!(!args[3].contains("octo") && !args[3].contains("eng-4"));
        assert_eq!(
            args[4..],
            [
                "-f",
                "o=octo",
                "-f",
                "n=app",
                "-f",
                "h0=eng-412",
                "-f",
                "h1=eng-410"
            ]
        );
    }

    #[test]
    fn the_recorded_answer_gives_each_branchs_pull_requests_newest_first() {
        let pulls = read(RECORDED, Some("t3/pr-panel")).unwrap();
        let numbers: Vec<(u64, &str)> = pulls
            .iter()
            .map(|pull| (pull.number, pull.head_branch.as_str()))
            .collect();
        assert_eq!(numbers, [(75, "t3/pr-panel"), (68, "t3/git-button")]);
        assert_eq!(pulls[0].state, PrState::Open);
        assert_eq!(pulls[0].author.as_deref(), Some("erykhad"));
        assert_eq!(pulls[0].base_branch, "t3/github-foundation");
        assert_eq!(pulls[0].checks, Some(Checks::Passing));
        assert!(pulls[0].created_at_ms.unwrap() > 1_790_000_000_000);
    }

    fn node(number: u64, head: &str) -> serde_json::Value {
        serde_json::json!({
            "number": number, "title": "t", "url": "u", "state": "OPEN", "isDraft": false,
            "createdAt": "2026-12-20T00:28:16Z", "author": null, "reviewDecision": "APPROVED",
            "baseRefName": "main", "headRefName": head, "isCrossRepository": false,
            "comments": { "totalCount": 2 },
            "commits": { "nodes": [{ "commit": { "statusCheckRollup": { "state": "FAILURE",
                "contexts": {
                    "checkRunCountsByState": [{ "state": "FAILURE", "count": 1 }, { "state": "SUCCESS", "count": 3 }],
                    "statusContextCountsByState": [{ "state": "ERROR", "count": 1 }]
                } } } }] }
        })
    }

    fn answer(branches: &[Vec<serde_json::Value>]) -> String {
        let mut repository = serde_json::json!({ "defaultBranchRef": { "name": "main" } });
        for (i, nodes) in branches.iter().enumerate() {
            repository[format!("h{i}")] = serde_json::json!({ "nodes": nodes });
        }
        serde_json::json!({ "data": { "repository": repository } }).to_string()
    }

    #[test]
    fn failing_checks_are_counted_from_the_rollup() {
        let pulls = read(&answer(&[vec![node(5, "b")]]), None).unwrap();
        let ours = &pulls[0];
        assert_eq!(
            (
                ours.failing_checks,
                ours.comments,
                ours.review,
                ours.author.clone()
            ),
            (2, 2, Some(Review::Approved), None)
        );
        assert_eq!(ours.created_at_ms, Some(1_797_726_496_000));
    }

    /// Every branch starts at the default one, so a worktree's log names
    /// it: its pull requests are the thread's only while it works there.
    /// A fork's branch of the same name is somebody else's.
    #[test]
    fn the_default_branchs_and_forks_pull_requests_are_left_out() {
        let mut fork = node(7, "b");
        fork["isCrossRepository"] = true.into();
        let answer = answer(&[vec![node(5, "b"), fork], vec![node(6, "main")]]);
        let numbers = |current| -> Vec<u64> {
            read(&answer, current)
                .unwrap()
                .iter()
                .map(|pull| pull.number)
                .collect()
        };
        assert_eq!(numbers(Some("b")), [5]);
        assert_eq!(numbers(Some("main")), [6, 5]);
    }

    #[test]
    fn a_repository_github_cannot_resolve_is_an_error_in_its_words() {
        let answer = r#"{"data":{"repository":null},"errors":[{"message":"Could not resolve to a Repository with the name 'o/n'."}]}"#;
        assert_eq!(
            read(answer, None),
            Err("Could not resolve to a Repository with the name 'o/n'.".into())
        );
    }
}
