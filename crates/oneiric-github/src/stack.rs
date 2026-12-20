//! A thread's pull requests, as the Pull requests panel lists them: the
//! branch's own (open, merged and closed) and the stack its open one sits
//! in, read on demand for the one thread shown (ADR 0022).
//!
//! One query answers it: the branch's newest pull requests by
//! `headRefName`, and the repository's newest open ones, from which the
//! stack is worked out here: the open pull requests under the branch's
//! (the one whose branch it merges into, and so on down to the
//! repository's default branch) and those built on it (merging into its
//! branch, and so on up). It costs two points (checked against GitHub when
//! it was written), and is asked only while the panel is open. A stack
//! with a pull request outside the newest [`OPEN_PULLS`] open ones ends
//! there.

use std::collections::BTreeSet;

use serde::Deserialize;

use crate::pulls::{Checks, PrState, QueryError, Review};
use crate::remote::Repo;
use crate::run::Gh;
use crate::time::timestamp_ms;

/// How many of the branch's own pull requests, newest first, are listed.
const OWN_PULLS: usize = 10;
/// How many of the repository's open pull requests, newest first, the
/// stack is looked for among.
pub const OPEN_PULLS: usize = 100;
/// How deep a stack is followed, against a cycle GitHub should not allow.
const MAX_DEPTH: usize = 20;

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

/// A pull request in a stack: how deep (0 is the one merging into the
/// default branch), and whether it is the branch's own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stacked {
    pub depth: usize,
    pub own: bool,
    pub pull: PullSummary,
}

/// A branch's pull requests, as the panel lists them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BranchPulls {
    /// The repository's default branch; `None` if it has none.
    pub default_branch: Option<String>,
    /// The branch's open pull request with those under it and those built
    /// on it, a tree in depth-first order: each one's children (built on
    /// it) after it, one level deeper. Empty when the branch has no open
    /// pull request.
    pub stack: Vec<Stacked>,
    /// The branch's other pull requests (merged or closed), newest first.
    pub earlier: Vec<PullSummary>,
}

/// The pull requests of `branch` in `repo`, with its stack.
pub async fn branch_pull_requests(
    gh: &dyn Gh,
    repo: &Repo,
    branch: &str,
) -> Result<BranchPulls, QueryError> {
    let ran = gh.run(args(repo, branch)).await?;
    read(&ran.stdout).map_err(|reason| {
        let said = ran.stderr.trim();
        QueryError::Failed(if said.is_empty() {
            reason
        } else {
            said.to_owned()
        })
    })
}

fn query() -> String {
    format!(
        "query($o: String!, $n: String!, $h: String!) {{ rateLimit {{ cost remaining resetAt }} \
         repository(owner: $o, name: $n) {{ defaultBranchRef {{ name }} \
         own: pullRequests(headRefName: $h, first: {OWN_PULLS}, orderBy: {{field: CREATED_AT, direction: DESC}}) {{ nodes {{ ...summary }} }} \
         open: pullRequests(states: OPEN, first: {OPEN_PULLS}, orderBy: {{field: CREATED_AT, direction: DESC}}) {{ nodes {{ ...summary }} }} }} }} \
         {SUMMARY_FRAGMENT}"
    )
}

/// What a list row needs of a pull request.
pub(crate) const SUMMARY_FRAGMENT: &str = "fragment summary on PullRequest { number title url state isDraft createdAt \
     author { login } reviewDecision baseRefName headRefName isCrossRepository comments { totalCount } \
     commits(last: 1) { nodes { commit { statusCheckRollup { state contexts(first: 0) { \
     checkRunCountsByState { state count } statusContextCountsByState { state count } } } } } } }";

/// `gh`'s arguments: the query, then the values as raw string fields.
pub(crate) fn args(repo: &Repo, branch: &str) -> Vec<String> {
    vec![
        "api".into(),
        "graphql".into(),
        "-f".into(),
        format!("query={}", query()),
        "-f".into(),
        format!("o={}", repo.owner),
        "-f".into(),
        format!("n={}", repo.name),
        "-f".into(),
        format!("h={branch}"),
    ]
}

/// The branch's pull requests from GitHub's answer `stdout`.
pub(crate) fn read(stdout: &str) -> Result<BranchPulls, String> {
    let answer: Answer = serde_json::from_str(stdout.trim())
        .map_err(|err| format!("GitHub's answer could not be read: {err}"))?;
    let Some(data) = answer.data else {
        return Err(first_error(answer.errors));
    };
    let Some(repository) = data.repository else {
        return Err(first_error(answer.errors));
    };
    let default_branch = repository.default_branch_ref.map(|branch| branch.name);
    let own: Vec<PullSummary> = summaries(repository.own.nodes);
    let open: Vec<PullSummary> = summaries(repository.open.nodes);
    Ok(stack(default_branch, own, open))
}

pub(crate) fn first_error(errors: Vec<GraphqlError>) -> String {
    errors
        .into_iter()
        .map(|error| error.message)
        .next()
        .unwrap_or_else(|| "GitHub answered with no data".to_owned())
}

fn summaries(nodes: Vec<Option<SummaryNode>>) -> Vec<PullSummary> {
    nodes
        .into_iter()
        .flatten()
        .filter(|node| !node.is_cross_repository)
        .map(SummaryNode::into_summary)
        .collect()
}

/// Lay out a branch's pull requests (`own`, newest first) and the stack
/// its open one sits in among the repository's `open` ones.
pub(crate) fn stack(
    default_branch: Option<String>,
    own: Vec<PullSummary>,
    open: Vec<PullSummary>,
) -> BranchPulls {
    let ours = own
        .iter()
        .find(|pull| matches!(pull.state, PrState::Open | PrState::Draft))
        .cloned();
    let earlier: Vec<PullSummary> = own
        .into_iter()
        .filter(|pull| Some(pull.number) != ours.as_ref().map(|ours| ours.number))
        .collect();
    let Some(ours) = ours else {
        return BranchPulls {
            default_branch,
            stack: Vec::new(),
            earlier,
        };
    };
    // Each branch's open pull request: its newest, as the open list is
    // newest first.
    let open_on = |head: &str| open.iter().find(|pull| pull.head_branch == head);
    let mut seen = BTreeSet::from([ours.number]);
    // Under it: down to the default branch, or as far as open ones go.
    let mut under = Vec::new();
    let mut base = ours.base_branch.clone();
    while Some(&base) != default_branch.as_ref() && under.len() < MAX_DEPTH {
        let Some(pull) = open_on(&base) else {
            break;
        };
        if !seen.insert(pull.number) {
            break;
        }
        base.clone_from(&pull.base_branch);
        under.push(pull.clone());
    }
    under.reverse();
    let mut stack: Vec<Stacked> = under
        .into_iter()
        .enumerate()
        .map(|(depth, pull)| Stacked {
            depth,
            own: false,
            pull,
        })
        .collect();
    let depth = stack.len();
    let head = ours.head_branch.clone();
    stack.push(Stacked {
        depth,
        own: true,
        pull: ours,
    });
    built_on(&open, &head, depth + 1, &mut seen, &mut stack);
    BranchPulls {
        default_branch,
        stack,
        earlier,
    }
}

/// Push the open pull requests that merge into `head`, oldest first, each
/// followed by those built on it.
fn built_on(
    open: &[PullSummary],
    head: &str,
    depth: usize,
    seen: &mut BTreeSet<u64>,
    stack: &mut Vec<Stacked>,
) {
    if depth > MAX_DEPTH {
        return;
    }
    let mut children: Vec<&PullSummary> = open
        .iter()
        .filter(|pull| pull.base_branch == head)
        .collect();
    children.sort_by_key(|pull| pull.number);
    for child in children {
        if !seen.insert(child.number) {
            continue;
        }
        stack.push(Stacked {
            depth,
            own: false,
            pull: child.clone(),
        });
        built_on(open, &child.head_branch, depth + 1, seen, stack);
    }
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
#[serde(rename_all = "camelCase")]
struct Repository {
    default_branch_ref: Option<BranchRef>,
    own: Connection,
    open: Connection,
}

#[derive(Deserialize)]
struct BranchRef {
    name: String,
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
struct SummaryNode {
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
    fn into_summary(self) -> PullSummary {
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
    /// branch `t3/github-foundation` of erykhad/oneiric (2026-12-20): its
    /// pull request #73 is based on #68's branch, as are #69 to #72.
    const RECORDED: &str = include_str!("../fixtures/graphql-branch-pull-requests.json");

    #[test]
    fn the_values_go_in_as_variables() {
        let args = args(&Repo::new("octo", "app"), "eng-412");
        assert!(args[3].starts_with("query=query($o: String!, $n: String!, $h: String!)"));
        assert!(!args[3].contains("octo"));
        assert_eq!(
            args[4..],
            ["-f", "o=octo", "-f", "n=app", "-f", "h=eng-412"]
        );
    }

    #[test]
    fn the_recorded_answer_gives_the_branchs_pull_request_under_the_one_it_builds_on() {
        let pulls = read(RECORDED).unwrap();
        assert_eq!(pulls.default_branch.as_deref(), Some("main"));
        let numbers: Vec<(usize, u64, bool)> = pulls
            .stack
            .iter()
            .map(|stacked| (stacked.depth, stacked.pull.number, stacked.own))
            .collect();
        // #69 to #72 build on #68 too, but not on this branch: they are
        // not this thread's.
        assert_eq!(numbers, [(0, 68, false), (1, 73, true)]);
        let ours = &pulls.stack[1].pull;
        assert_eq!(ours.author.as_deref(), Some("erykhad"));
        assert_eq!(ours.checks, Some(Checks::Passing));
        assert_eq!(ours.failing_checks, 0);
        assert_eq!(ours.base_branch, "t3/git-button");
        assert_eq!(
            ours.created_at_ms.map(|ms| ms > 1_790_000_000_000),
            Some(true)
        );
        assert!(pulls.earlier.is_empty());
    }

    fn pull(number: u64, state: PrState, base: &str, head: &str) -> PullSummary {
        PullSummary {
            number,
            title: format!("PR {number}"),
            url: format!("https://github.com/o/n/pull/{number}"),
            state,
            author: Some("octocat".into()),
            created_at_ms: None,
            review: None,
            checks: None,
            failing_checks: 0,
            comments: 0,
            base_branch: base.into(),
            head_branch: head.into(),
        }
    }

    #[test]
    fn a_stack_is_a_tree_from_the_default_branch_up_through_the_branchs_own() {
        let open = vec![
            pull(140, PrState::Open, "eng-412", "eng-415"),
            pull(134, PrState::Draft, "eng-412", "eng-413"),
            pull(135, PrState::Open, "eng-413", "eng-414"),
            pull(131, PrState::Open, "eng-410", "eng-412"),
            pull(130, PrState::Open, "main", "other"),
            pull(129, PrState::Open, "main", "eng-410"),
        ];
        let own = vec![
            pull(131, PrState::Open, "eng-410", "eng-412"),
            pull(127, PrState::Closed, "main", "eng-412"),
        ];
        let pulls = stack(Some("main".into()), own, open);
        let tree: Vec<(usize, u64)> = pulls
            .stack
            .iter()
            .map(|stacked| (stacked.depth, stacked.pull.number))
            .collect();
        assert_eq!(tree, [(0, 129), (1, 131), (2, 134), (3, 135), (2, 140)]);
        assert_eq!(pulls.earlier.len(), 1);
        assert_eq!(pulls.earlier[0].number, 127);
    }

    #[test]
    fn a_branch_with_no_open_pull_request_has_no_stack() {
        let own = vec![pull(126, PrState::Merged, "main", "eng-400")];
        let pulls = stack(Some("main".into()), own, Vec::new());
        assert!(pulls.stack.is_empty());
        assert_eq!(pulls.earlier[0].number, 126);
    }

    #[test]
    fn a_base_whose_pull_request_is_not_open_ends_the_stack() {
        let own = vec![pull(131, PrState::Open, "eng-410", "eng-412")];
        let open = own.clone();
        let pulls = stack(Some("main".into()), own, open);
        assert_eq!(pulls.stack.len(), 1);
        assert_eq!(pulls.stack[0].depth, 0);
    }

    #[test]
    fn failing_checks_are_counted_from_the_rollup() {
        let answer = serde_json::json!({ "data": { "repository": {
            "defaultBranchRef": { "name": "main" },
            "own": { "nodes": [{
                "number": 5, "title": "t", "url": "u", "state": "OPEN", "isDraft": false,
                "createdAt": "2026-12-20T00:28:16Z", "author": null, "reviewDecision": "APPROVED",
                "baseRefName": "main", "headRefName": "b", "isCrossRepository": false,
                "comments": { "totalCount": 2 },
                "commits": { "nodes": [{ "commit": { "statusCheckRollup": { "state": "FAILURE",
                    "contexts": {
                        "checkRunCountsByState": [{ "state": "FAILURE", "count": 1 }, { "state": "SUCCESS", "count": 3 }],
                        "statusContextCountsByState": [{ "state": "ERROR", "count": 1 }]
                    } } } }] }
            }] },
            "open": { "nodes": [] }
        } } });
        let pulls = read(&answer.to_string()).unwrap();
        let ours = &pulls.stack[0].pull;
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

    #[test]
    fn a_repository_github_cannot_resolve_is_an_error_in_its_words() {
        let answer = r#"{"data":{"repository":null},"errors":[{"message":"Could not resolve to a Repository with the name 'o/n'."}]}"#;
        assert_eq!(
            read(answer),
            Err("Could not resolve to a Repository with the name 'o/n'.".into())
        );
    }
}
