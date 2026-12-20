//! Every branch's pull request, in one GraphQL query.
//!
//! GitHub gives a user 5,000 GraphQL points an hour, shared with every
//! other `gh` call they make (an agent's included); one query per thread
//! every few seconds runs out at about twenty threads. So one query asks
//! for every branch at once: a `repository` field per repository (by
//! alias, `r0`, `r1`, …) and in it a `pullRequests(headRefName:)` field
//! per branch (`h0`, `h1`, …), which costs one point for up to a hundred
//! nodes. The values go in as GraphQL variables (`gh api graphql -f
//! o0=owner`), never into the query's text, so a branch name cannot change
//! the query.
//!
//! A branch's pull request is its open one, else its latest: the newest
//! few are asked for, newest first. One from a fork that happens to use
//! the same branch name is not the branch's.

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::remote::Repo;
use crate::run::{Gh, RunError};

/// The most branches one query asks about; more go in further queries.
/// Fifty keeps the query's text (an argument to `gh`) well inside
/// Windows' command line limit.
pub const MAX_HEADS_PER_QUERY: usize = 50;

/// How many of a branch's pull requests, newest first, are looked at for
/// an open one.
const PULLS_PER_BRANCH: usize = 5;

/// A branch on GitHub: the repository and the branch's name there.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Head {
    pub repo: Repo,
    pub branch: String,
}

impl Head {
    pub fn new(repo: Repo, branch: impl Into<String>) -> Self {
        Self {
            repo,
            branch: branch.into(),
        }
    }
}

/// A branch's pull request, as GitHub last said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequest {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub state: PrState,
    /// What its reviews add up to, if its repository asks for reviews.
    pub review: Option<Review>,
    /// What its head commit's checks add up to; `None` with no checks.
    pub checks: Option<Checks>,
    /// The branch it would merge into.
    pub base_branch: String,
    /// Whether GitHub would merge it now, and if not, why; `None` when
    /// GitHub did not say.
    pub merge_state: Option<MergeState>,
}

/// GitHub's `mergeStateStatus`: whether the pull request can be merged
/// now, and what stands in the way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeState {
    /// Mergeable, with passing checks.
    Clean,
    /// Mergeable, but some checks that are not required fail.
    Unstable,
    /// Mergeable once its branch is brought up to date with the base
    /// (the base branch's protection asks for that).
    Behind,
    /// Blocked by the base branch's rules: a review or check missing.
    Blocked,
    /// Conflicts with the base.
    Dirty,
    /// A draft cannot be merged.
    Draft,
    /// GitHub is still working it out.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrState {
    Open,
    /// Open, as a draft.
    Draft,
    Merged,
    Closed,
}

/// GitHub's review decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Review {
    Approved,
    ChangesRequested,
    ReviewRequired,
}

/// The head commit's checks and statuses, rolled up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Checks {
    Passing,
    Failing,
    Pending,
}

/// Why the pull requests could not be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum QueryError {
    #[error(transparent)]
    Run(#[from] RunError),
    /// `gh` ran and answered with no data, in its own words.
    #[error("{0}")]
    Failed(String),
}

/// The pull request of each of `heads`, in the same order (`None` for a
/// branch with none, or in a repository GitHub does not show this user).
/// Up to [`MAX_HEADS_PER_QUERY`] branches cost one query.
pub async fn pull_requests(
    gh: &dyn Gh,
    heads: &[Head],
) -> Result<Vec<Option<PullRequest>>, QueryError> {
    let mut found = Vec::with_capacity(heads.len());
    for chunk in heads.chunks(MAX_HEADS_PER_QUERY) {
        let query = Query::new(chunk);
        let ran = gh.run(query.args()).await?;
        // A repository GitHub cannot resolve is an error beside the data
        // of the rest, and gh exits 1: the data still counts.
        found.extend(query.read(&ran.stdout).map_err(|reason| {
            let said = ran.stderr.trim();
            QueryError::Failed(if said.is_empty() {
                reason
            } else {
                said.to_owned()
            })
        })?);
    }
    Ok(found)
}

/// One query: which repository and branch each alias stands for.
#[derive(Debug)]
pub(crate) struct Query<'a> {
    heads: &'a [Head],
    /// Each repository, in order of first appearance, with the index in
    /// `heads` of each of its branches.
    repos: Vec<(&'a Repo, Vec<usize>)>,
}

impl<'a> Query<'a> {
    pub(crate) fn new(heads: &'a [Head]) -> Self {
        let mut repos: Vec<(&Repo, Vec<usize>)> = Vec::new();
        for (index, head) in heads.iter().enumerate() {
            match repos.iter_mut().find(|(repo, _)| **repo == head.repo) {
                Some((_, indices)) => indices.push(index),
                None => repos.push((&head.repo, vec![index])),
            }
        }
        Self { heads, repos }
    }

    /// The query's text: its variables, then a field per repository and
    /// branch.
    pub(crate) fn text(&self) -> String {
        let mut variables = Vec::new();
        let mut fields = String::new();
        for (r, (_, indices)) in self.repos.iter().enumerate() {
            variables.push(format!("$o{r}: String!, $n{r}: String!"));
            fields.push_str(&format!("r{r}: repository(owner: $o{r}, name: $n{r}) {{ "));
            for h in 0..indices.len() {
                variables.push(format!("$h{r}_{h}: String!"));
                fields.push_str(&format!(
                    "h{h}: pullRequests(headRefName: $h{r}_{h}, first: {PULLS_PER_BRANCH}, \
                     orderBy: {{field: CREATED_AT, direction: DESC}}) {{ ...pulls }} "
                ));
            }
            fields.push_str("} ");
        }
        format!(
            "query({}) {{ rateLimit {{ cost remaining resetAt }} {fields}}} fragment pulls on PullRequestConnection {{ nodes {{ \
             number title url state isDraft reviewDecision mergeStateStatus baseRefName isCrossRepository \
             commits(last: 1) {{ nodes {{ commit {{ statusCheckRollup {{ state }} }} }} }} }} }}",
            variables.join(", ")
        )
    }

    /// `gh`'s arguments: the query, then each variable as a raw string
    /// field (`-f`, which reads no file and parses no number).
    pub(crate) fn args(&self) -> Vec<String> {
        let mut args = vec![
            "api".to_owned(),
            "graphql".to_owned(),
            "-f".to_owned(),
            format!("query={}", self.text()),
        ];
        for (r, (repo, indices)) in self.repos.iter().enumerate() {
            args.extend([
                "-f".to_owned(),
                format!("o{r}={}", repo.owner),
                "-f".to_owned(),
                format!("n{r}={}", repo.name),
            ]);
            for (h, index) in indices.iter().enumerate() {
                args.extend([
                    "-f".to_owned(),
                    format!("h{r}_{h}={}", self.heads[*index].branch),
                ]);
            }
        }
        args
    }

    /// Each branch's pull request from the answer `stdout`, in the order
    /// of `heads`; `Err` (why) for an answer with no data.
    pub(crate) fn read(&self, stdout: &str) -> Result<Vec<Option<PullRequest>>, String> {
        let answer: Answer = serde_json::from_str(stdout.trim())
            .map_err(|err| format!("GitHub's answer could not be read: {err}"))?;
        let Some(data) = answer.data else {
            return Err(answer
                .errors
                .into_iter()
                .map(|error| error.message)
                .next()
                .unwrap_or_else(|| "GitHub answered with no data".to_owned()));
        };
        if let Some(Ok(limit)) = data.get("rateLimit").map(RateLimit::deserialize) {
            if limit.remaining < LOW_POINTS {
                tracing::warn!(
                    remaining = limit.remaining,
                    resets_at = %limit.reset_at,
                    "few GitHub GraphQL points are left this hour"
                );
            } else {
                tracing::debug!(
                    cost = limit.cost,
                    remaining = limit.remaining,
                    "pull requests read"
                );
            }
        }
        let mut found = vec![None; self.heads.len()];
        for (r, (_, indices)) in self.repos.iter().enumerate() {
            // Null for a repository GitHub could not resolve.
            let Some(Ok(Some(repo))) = data
                .get(&format!("r{r}"))
                .map(Option::<BTreeMap<String, Option<Connection>>>::deserialize)
            else {
                continue;
            };
            for (h, index) in indices.iter().enumerate() {
                if let Some(Some(pulls)) = repo.get(&format!("h{h}")) {
                    found[*index] = pick(&pulls.nodes);
                }
            }
        }
        Ok(found)
    }
}

#[derive(Deserialize)]
struct Answer {
    data: Option<BTreeMap<String, serde_json::Value>>,
    #[serde(default)]
    errors: Vec<GraphqlError>,
}

/// Fewer GraphQL points left than this is worth a warning in the log.
const LOW_POINTS: u64 = 500;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RateLimit {
    cost: u64,
    remaining: u64,
    reset_at: String,
}

#[derive(Deserialize)]
struct GraphqlError {
    message: String,
}

#[derive(Deserialize)]
struct Connection {
    #[serde(default)]
    nodes: Vec<Option<Node>>,
}

#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Node {
    number: u64,
    title: String,
    url: String,
    state: String,
    #[serde(default)]
    is_draft: bool,
    review_decision: Option<String>,
    #[serde(default)]
    merge_state_status: Option<String>,
    base_ref_name: String,
    #[serde(default)]
    is_cross_repository: bool,
    commits: Option<Commits>,
}

#[derive(Deserialize, Clone)]
struct Commits {
    #[serde(default)]
    nodes: Vec<Option<CommitNode>>,
}

#[derive(Deserialize, Clone)]
struct CommitNode {
    commit: Option<Commit>,
}

#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Commit {
    status_check_rollup: Option<Rollup>,
}

#[derive(Deserialize, Clone)]
struct Rollup {
    state: String,
}

/// The branch's pull request among `nodes` (newest first): its open one,
/// else its latest, leaving out any from a fork.
fn pick(nodes: &[Option<Node>]) -> Option<PullRequest> {
    let own: Vec<&Node> = nodes
        .iter()
        .flatten()
        .filter(|node| !node.is_cross_repository)
        .collect();
    let node = own
        .iter()
        .find(|node| node.state == "OPEN")
        .or_else(|| own.first())?;
    Some(PullRequest {
        number: node.number,
        title: node.title.clone(),
        url: node.url.clone(),
        state: match (node.state.as_str(), node.is_draft) {
            ("MERGED", _) => PrState::Merged,
            ("CLOSED", _) => PrState::Closed,
            (_, true) => PrState::Draft,
            _ => PrState::Open,
        },
        review: match node.review_decision.as_deref() {
            Some("APPROVED") => Some(Review::Approved),
            Some("CHANGES_REQUESTED") => Some(Review::ChangesRequested),
            Some("REVIEW_REQUIRED") => Some(Review::ReviewRequired),
            _ => None,
        },
        checks: node
            .commits
            .as_ref()
            .and_then(|commits| commits.nodes.iter().flatten().next())
            .and_then(|node| node.commit.as_ref())
            .and_then(|commit| commit.status_check_rollup.as_ref())
            .and_then(|rollup| match rollup.state.as_str() {
                "SUCCESS" => Some(Checks::Passing),
                "FAILURE" | "ERROR" => Some(Checks::Failing),
                "PENDING" | "EXPECTED" => Some(Checks::Pending),
                _ => None,
            }),
        base_branch: node.base_ref_name.clone(),
        merge_state: node.merge_state_status.as_deref().map(|state| match state {
            "CLEAN" | "HAS_HOOKS" => MergeState::Clean,
            "UNSTABLE" => MergeState::Unstable,
            "BEHIND" => MergeState::Behind,
            "BLOCKED" => MergeState::Blocked,
            "DIRTY" => MergeState::Dirty,
            "DRAFT" => MergeState::Draft,
            _ => MergeState::Unknown,
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn heads() -> Vec<Head> {
        let oneiric = Repo::new("erykhad", "oneiric");
        vec![
            Head::new(oneiric.clone(), "t3/git-button"),
            Head::new(Repo::new("erykhad", "does-not-exist-xyz"), "main"),
            Head::new(oneiric.clone(), "t3/worktree-cleanup"),
            Head::new(oneiric, "nope-branch"),
        ]
    }

    #[test]
    fn one_field_per_repository_and_branch_with_the_values_as_variables() {
        let heads = heads();
        let query = Query::new(&heads);
        let text = query.text();
        assert!(text.contains("rateLimit { cost remaining resetAt }"));
        // Checked against GitHub (2026-12-20): still one point, and no
        // preview header needed.
        assert!(text.contains(" mergeStateStatus "));
        assert!(text.starts_with(
            "query($o0: String!, $n0: String!, $h0_0: String!, $h0_1: String!, $h0_2: String!, \
             $o1: String!, $n1: String!, $h1_0: String!)"
        ));
        assert!(text.contains("r0: repository(owner: $o0, name: $n0)"));
        assert!(text.contains("h2: pullRequests(headRefName: $h0_2, first: 5"));
        assert!(text.contains("r1: repository(owner: $o1, name: $n1)"));
        assert!(!text.contains("erykhad"), "values stay out of the text");
        assert_eq!(
            query.args()[4..],
            [
                "-f",
                "o0=erykhad",
                "-f",
                "n0=oneiric",
                "-f",
                "h0_0=t3/git-button",
                "-f",
                "h0_1=t3/worktree-cleanup",
                "-f",
                "h0_2=nope-branch",
                "-f",
                "o1=erykhad",
                "-f",
                "n1=does-not-exist-xyz",
                "-f",
                "h1_0=main",
            ]
        );
    }

    /// Recorded from GitHub through gh 2.106.0 with this query's shape
    /// (2026-12-20); the repository that does not exist came back null
    /// beside an error, with gh exiting 1.
    const RECORDED: &str = include_str!("../fixtures/graphql-pull-requests.json");

    #[test]
    fn the_recorded_answer_gives_each_branch_its_pull_request() {
        let heads = heads();
        let found = Query::new(&heads).read(RECORDED).unwrap();
        assert_eq!(
            found[0],
            Some(PullRequest {
                number: 68,
                title: "Add the git button: commit, push and pull a thread's work".into(),
                url: "https://github.com/erykhad/oneiric/pull/68".into(),
                state: PrState::Open,
                review: None,
                checks: Some(Checks::Pending),
                base_branch: "main".into(),
                // Recorded before the query asked for it.
                merge_state: None,
            })
        );
        assert_eq!(found[1], None, "a repository GitHub could not resolve");
        let merged = found[2].as_ref().unwrap();
        assert_eq!(
            (merged.number, merged.state, merged.checks),
            (67, PrState::Merged, Some(Checks::Passing))
        );
        assert_eq!(found[3], None, "a branch with no pull request");
    }

    fn node(number: u64, state: &str, draft: bool, fork: bool) -> serde_json::Value {
        serde_json::json!({
            "number": number, "title": format!("PR {number}"),
            "url": format!("https://github.com/o/n/pull/{number}"),
            "state": state, "isDraft": draft, "reviewDecision": "CHANGES_REQUESTED",
            "mergeStateStatus": "BEHIND",
            "baseRefName": "main", "isCrossRepository": fork,
            "commits": { "nodes": [{ "commit": { "statusCheckRollup": { "state": "FAILURE" } } }] }
        })
    }

    fn answer(nodes: Vec<serde_json::Value>) -> String {
        serde_json::json!({ "data": { "r0": { "h0": { "nodes": nodes } } } }).to_string()
    }

    #[test]
    fn the_open_pull_request_wins_over_newer_closed_ones_and_forks_are_left_out() {
        let heads = [Head::new(Repo::new("o", "n"), "b")];
        let query = Query::new(&heads);
        let read = |nodes| query.read(&answer(nodes)).unwrap().remove(0);
        let found = read(vec![
            node(9, "OPEN", false, true),
            node(8, "CLOSED", false, false),
            node(7, "OPEN", true, false),
        ])
        .unwrap();
        assert_eq!(
            (found.number, found.state, found.review, found.checks),
            (
                7,
                PrState::Draft,
                Some(Review::ChangesRequested),
                Some(Checks::Failing)
            )
        );
        assert_eq!(found.merge_state, Some(MergeState::Behind));
        let latest = read(vec![
            node(8, "CLOSED", false, false),
            node(5, "MERGED", false, false),
        ])
        .unwrap();
        assert_eq!((latest.number, latest.state), (8, PrState::Closed));
        assert_eq!(read(vec![node(9, "OPEN", false, true)]), None);
    }

    #[test]
    fn an_answer_with_no_data_is_an_error_in_githubs_words() {
        let heads = [Head::new(Repo::new("o", "n"), "b")];
        let query = Query::new(&heads);
        assert_eq!(
            query.read(r#"{"errors":[{"message":"Bad credentials"}]}"#),
            Err("Bad credentials".into())
        );
        assert!(query.read("not json").is_err());
    }
}
