//! One pull request as GitHub's own page shows it: its state, people,
//! labels, description, checks and activity, read on demand for the one
//! pull request open in the Pull requests panel (ADR 0022).
//!
//! One query, by number, costs one point (checked against GitHub when it
//! was written). Its activity is the newest [`ACTIVITY`] items of its
//! timeline that the panel shows (comments, reviews, commits, review
//! requests and its merging, closing and reopening), oldest first;
//! [`PullOverview::earlier_activity`] says whether older ones were left out.

use serde::Deserialize;

use crate::pulls::{Checks, PrState, QueryError, Review};
use crate::remote::Repo;
use crate::run::Gh;
use crate::stack::{Count, GraphqlError, Login, checks, first_error, pr_state, review};
use crate::time::timestamp_ms;

/// How many timeline items, newest first, are read.
pub const ACTIVITY: usize = 100;
/// How many checks of its head commit are read.
const CHECKS: usize = 100;
/// How many reviewers, assignees, labels and closing issues are read.
const PEOPLE: usize = 20;

/// One pull request, in full.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullOverview {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub state: PrState,
    pub author: Option<String>,
    pub created_at_ms: Option<u64>,
    pub additions: u64,
    pub deletions: u64,
    pub changed_files: u64,
    pub commits: u64,
    pub base_branch: String,
    pub head_branch: String,
    /// Whether it merges cleanly; `None` while GitHub works it out or once
    /// it is merged or closed.
    pub mergeable: Option<bool>,
    pub review: Option<Review>,
    /// Who reviewed it (each one's latest verdict) and who is asked to.
    pub reviewers: Vec<Reviewer>,
    pub assignees: Vec<String>,
    pub labels: Vec<Label>,
    pub milestone: Option<String>,
    /// The issues it closes when it merges.
    pub closing_issues: Vec<IssueRef>,
    /// Its description, in GitHub's Markdown.
    pub body: String,
    /// Its head commit's checks, rolled up; `None` with no checks.
    pub checks: Option<Checks>,
    pub check_runs: Vec<Check>,
    /// Its timeline, oldest first.
    pub activity: Vec<Activity>,
    /// Older timeline items were left out.
    pub earlier_activity: bool,
}

/// A reviewer and where they stand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reviewer {
    /// A login, or a team's name.
    pub name: String,
    pub verdict: Verdict,
}

/// A reviewer's latest verdict, or that one is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Requested,
    Approved,
    ChangesRequested,
    Commented,
    Dismissed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Label {
    pub name: String,
    /// Its colour as GitHub gives it: six hex digits, no `#`.
    pub color: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueRef {
    pub number: u64,
    pub title: String,
    pub url: String,
}

/// One check of the head commit: a check run or a commit status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub name: String,
    /// The workflow or app it belongs to, if GitHub says.
    pub group: Option<String>,
    pub state: CheckState,
    /// Where its details are.
    pub url: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckState {
    Passed,
    Failed,
    /// Queued, running or expected.
    Pending,
    Skipped,
    Neutral,
    Cancelled,
}

/// One item of the timeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Activity {
    Comment {
        author: Option<String>,
        at_ms: Option<u64>,
        body: String,
        url: String,
    },
    Review {
        author: Option<String>,
        at_ms: Option<u64>,
        verdict: Verdict,
        body: String,
        /// How many inline comments it has.
        comments: u32,
        url: String,
    },
    Commit {
        /// The author's login, else the name in the commit.
        author: Option<String>,
        at_ms: Option<u64>,
        oid: String,
        short_oid: String,
        headline: String,
    },
    ReviewRequested {
        actor: Option<String>,
        at_ms: Option<u64>,
        reviewer: Option<String>,
    },
    ReadyForReview {
        actor: Option<String>,
        at_ms: Option<u64>,
    },
    Merged {
        actor: Option<String>,
        at_ms: Option<u64>,
        into: String,
    },
    Closed {
        actor: Option<String>,
        at_ms: Option<u64>,
    },
    Reopened {
        actor: Option<String>,
        at_ms: Option<u64>,
    },
}

/// Pull request `number` of `repo`, in full; `Ok(None)` if it has none by
/// that number.
pub async fn pull_request_overview(
    gh: &dyn Gh,
    repo: &Repo,
    number: u64,
) -> Result<Option<PullOverview>, QueryError> {
    let ran = gh.run(args(repo, number)).await?;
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
        "query($o: String!, $n: String!, $number: Int!) {{ rateLimit {{ cost remaining resetAt }} \
         repository(owner: $o, name: $n) {{ pullRequest(number: $number) {{ \
         number title url state isDraft createdAt author {{ login }} body \
         additions deletions changedFiles baseRefName headRefName mergeable reviewDecision \
         reviewRequests(first: {PEOPLE}) {{ nodes {{ requestedReviewer {{ __typename \
         ... on User {{ login }} ... on Team {{ name }} ... on Mannequin {{ login }} ... on Bot {{ login }} }} }} }} \
         latestOpinionatedReviews(first: {PEOPLE}) {{ nodes {{ author {{ login }} state }} }} \
         assignees(first: {PEOPLE}) {{ nodes {{ login }} }} \
         labels(first: {PEOPLE}) {{ nodes {{ name color }} }} \
         milestone {{ title }} \
         closingIssuesReferences(first: {PEOPLE}) {{ nodes {{ number title url }} }} \
         commits(last: 1) {{ totalCount nodes {{ commit {{ statusCheckRollup {{ state contexts(first: {CHECKS}) {{ nodes {{ __typename \
         ... on CheckRun {{ name status conclusion detailsUrl checkSuite {{ workflowRun {{ workflow {{ name }} }} app {{ name }} }} }} \
         ... on StatusContext {{ context state targetUrl }} }} }} }} }} }} }} \
         timelineItems(last: {ACTIVITY}, itemTypes: [ISSUE_COMMENT, PULL_REQUEST_REVIEW, PULL_REQUEST_COMMIT, \
         REVIEW_REQUESTED_EVENT, READY_FOR_REVIEW_EVENT, MERGED_EVENT, CLOSED_EVENT, REOPENED_EVENT]) {{ pageInfo {{ hasPreviousPage }} nodes {{ __typename \
         ... on IssueComment {{ author {{ login }} createdAt body url }} \
         ... on PullRequestReview {{ author {{ login }} state submittedAt createdAt body url comments {{ totalCount }} }} \
         ... on PullRequestCommit {{ commit {{ oid abbreviatedOid messageHeadline committedDate author {{ user {{ login }} name }} }} }} \
         ... on ReviewRequestedEvent {{ actor {{ login }} createdAt requestedReviewer {{ __typename ... on User {{ login }} ... on Team {{ name }} }} }} \
         ... on ReadyForReviewEvent {{ actor {{ login }} createdAt }} \
         ... on MergedEvent {{ actor {{ login }} createdAt mergeRefName }} \
         ... on ClosedEvent {{ actor {{ login }} createdAt }} \
         ... on ReopenedEvent {{ actor {{ login }} createdAt }} }} }} }} }} }}"
    )
}

/// `gh`'s arguments: the query, the owner and name as raw strings, and the
/// number as a typed field (`-F`, which makes it an `Int`; it is ours, so
/// nothing else `-F` reads into a value can come of it).
pub(crate) fn args(repo: &Repo, number: u64) -> Vec<String> {
    vec![
        "api".into(),
        "graphql".into(),
        "-f".into(),
        format!("query={}", query()),
        "-f".into(),
        format!("o={}", repo.owner),
        "-f".into(),
        format!("n={}", repo.name),
        "-F".into(),
        format!("number={number}"),
    ]
}

pub(crate) fn read(stdout: &str) -> Result<Option<PullOverview>, String> {
    let answer: Answer = serde_json::from_str(stdout.trim())
        .map_err(|err| format!("GitHub's answer could not be read: {err}"))?;
    let Some(data) = answer.data else {
        return Err(first_error(answer.errors));
    };
    let Some(repository) = data.repository else {
        return Err(first_error(answer.errors));
    };
    Ok(repository.pull_request.map(Node::into_overview))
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
#[serde(rename_all = "camelCase")]
struct Repository {
    pull_request: Option<Node>,
}

#[derive(Deserialize)]
struct Nodes<T> {
    #[serde(default = "Vec::new")]
    nodes: Vec<Option<T>>,
}

impl<T> Nodes<T> {
    fn into_iter(self) -> impl Iterator<Item = T> {
        self.nodes.into_iter().flatten()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Node {
    number: u64,
    title: String,
    url: String,
    state: String,
    #[serde(default)]
    is_draft: bool,
    created_at: Option<String>,
    author: Option<Login>,
    #[serde(default)]
    body: String,
    #[serde(default)]
    additions: u64,
    #[serde(default)]
    deletions: u64,
    #[serde(default)]
    changed_files: u64,
    base_ref_name: String,
    head_ref_name: String,
    mergeable: Option<String>,
    review_decision: Option<String>,
    review_requests: Option<Nodes<ReviewRequest>>,
    latest_opinionated_reviews: Option<Nodes<LatestReview>>,
    assignees: Option<Nodes<Login>>,
    labels: Option<Nodes<LabelNode>>,
    milestone: Option<Milestone>,
    closing_issues_references: Option<Nodes<IssueNode>>,
    commits: Option<Commits>,
    timeline_items: Option<Timeline>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReviewRequest {
    requested_reviewer: Option<Reviewable>,
}

/// A user, team, bot or mannequin: a login or a name.
#[derive(Deserialize)]
struct Reviewable {
    login: Option<String>,
    name: Option<String>,
}

impl Reviewable {
    fn name(self) -> Option<String> {
        self.login.or(self.name)
    }
}

#[derive(Deserialize)]
struct LatestReview {
    author: Option<Login>,
    state: String,
}

#[derive(Deserialize)]
struct LabelNode {
    name: String,
    #[serde(default)]
    color: String,
}

#[derive(Deserialize)]
struct Milestone {
    title: String,
}

#[derive(Deserialize)]
struct IssueNode {
    number: u64,
    title: String,
    url: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Commits {
    #[serde(default)]
    total_count: u64,
    #[serde(default)]
    nodes: Vec<Option<CommitNode>>,
}

#[derive(Deserialize)]
struct CommitNode {
    commit: Option<HeadCommit>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HeadCommit {
    status_check_rollup: Option<Rollup>,
}

#[derive(Deserialize)]
struct Rollup {
    state: String,
    contexts: Option<Nodes<Context>>,
}

#[derive(Deserialize)]
#[serde(tag = "__typename")]
enum Context {
    #[serde(rename_all = "camelCase")]
    CheckRun {
        name: String,
        status: String,
        conclusion: Option<String>,
        details_url: Option<String>,
        check_suite: Option<CheckSuite>,
    },
    #[serde(rename_all = "camelCase")]
    StatusContext {
        context: String,
        state: String,
        target_url: Option<String>,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CheckSuite {
    workflow_run: Option<WorkflowRun>,
    app: Option<Named>,
}

#[derive(Deserialize)]
struct WorkflowRun {
    workflow: Option<Named>,
}

#[derive(Deserialize)]
struct Named {
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Timeline {
    page_info: Option<PageInfo>,
    #[serde(default)]
    nodes: Vec<Option<Item>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    #[serde(default)]
    has_previous_page: bool,
}

#[derive(Deserialize)]
#[serde(tag = "__typename")]
enum Item {
    #[serde(rename_all = "camelCase")]
    IssueComment {
        author: Option<Login>,
        created_at: Option<String>,
        #[serde(default)]
        body: String,
        url: String,
    },
    #[serde(rename_all = "camelCase")]
    PullRequestReview {
        author: Option<Login>,
        state: String,
        submitted_at: Option<String>,
        created_at: Option<String>,
        #[serde(default)]
        body: String,
        url: String,
        comments: Option<Count>,
    },
    PullRequestCommit {
        commit: TimelineCommit,
    },
    #[serde(rename_all = "camelCase")]
    ReviewRequestedEvent {
        actor: Option<Login>,
        created_at: Option<String>,
        requested_reviewer: Option<Reviewable>,
    },
    #[serde(rename_all = "camelCase")]
    ReadyForReviewEvent {
        actor: Option<Login>,
        created_at: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    MergedEvent {
        actor: Option<Login>,
        created_at: Option<String>,
        #[serde(default)]
        merge_ref_name: String,
    },
    #[serde(rename_all = "camelCase")]
    ClosedEvent {
        actor: Option<Login>,
        created_at: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    ReopenedEvent {
        actor: Option<Login>,
        created_at: Option<String>,
    },
    /// Anything else GitHub may add: left out.
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TimelineCommit {
    oid: String,
    abbreviated_oid: String,
    #[serde(default)]
    message_headline: String,
    committed_date: Option<String>,
    author: Option<CommitAuthor>,
}

#[derive(Deserialize)]
struct CommitAuthor {
    user: Option<Login>,
    name: Option<String>,
}

fn login(login: Option<Login>) -> Option<String> {
    login.map(|login| login.login)
}

fn at(text: Option<&str>) -> Option<u64> {
    text.and_then(timestamp_ms)
}

fn verdict(state: &str) -> Verdict {
    match state {
        "APPROVED" => Verdict::Approved,
        "CHANGES_REQUESTED" => Verdict::ChangesRequested,
        "DISMISSED" => Verdict::Dismissed,
        "PENDING" => Verdict::Requested,
        _ => Verdict::Commented,
    }
}

fn check_run_state(status: &str, conclusion: Option<&str>) -> CheckState {
    if status != "COMPLETED" {
        return CheckState::Pending;
    }
    match conclusion {
        Some("SUCCESS") => CheckState::Passed,
        Some("SKIPPED") => CheckState::Skipped,
        Some("NEUTRAL") => CheckState::Neutral,
        Some("CANCELLED") => CheckState::Cancelled,
        Some("STALE") | None => CheckState::Pending,
        Some(_) => CheckState::Failed,
    }
}

fn status_state(state: &str) -> CheckState {
    match state {
        "SUCCESS" => CheckState::Passed,
        "FAILURE" | "ERROR" => CheckState::Failed,
        _ => CheckState::Pending,
    }
}

impl Node {
    fn into_overview(self) -> PullOverview {
        let state = pr_state(&self.state, self.is_draft);
        let mut reviewers: Vec<Reviewer> = self
            .latest_opinionated_reviews
            .map(Nodes::into_iter)
            .into_iter()
            .flatten()
            .filter_map(|review| {
                Some(Reviewer {
                    name: login(review.author)?,
                    verdict: verdict(&review.state),
                })
            })
            .collect();
        for requested in self
            .review_requests
            .map(Nodes::into_iter)
            .into_iter()
            .flatten()
            .filter_map(|request| request.requested_reviewer?.name())
        {
            // Asked again after reviewing: the request is what stands.
            reviewers.retain(|reviewer| reviewer.name != requested);
            reviewers.push(Reviewer {
                name: requested,
                verdict: Verdict::Requested,
            });
        }
        let (commits, rollup) = match self.commits {
            Some(commits) => (
                commits.total_count,
                commits
                    .nodes
                    .into_iter()
                    .flatten()
                    .next()
                    .and_then(|node| node.commit)
                    .and_then(|commit| commit.status_check_rollup),
            ),
            None => (0, None),
        };
        let (checks_rollup, check_runs) = match rollup {
            Some(rollup) => (
                checks(&rollup.state),
                rollup
                    .contexts
                    .map(Nodes::into_iter)
                    .into_iter()
                    .flatten()
                    .map(Context::into_check)
                    .collect(),
            ),
            None => (None, Vec::new()),
        };
        let (activity, earlier_activity) = match self.timeline_items {
            Some(timeline) => {
                let activity: Vec<Activity> = timeline
                    .nodes
                    .into_iter()
                    .flatten()
                    .filter_map(Item::into_activity)
                    .collect();
                (
                    activity,
                    timeline
                        .page_info
                        .is_some_and(|page| page.has_previous_page),
                )
            }
            None => (Vec::new(), false),
        };
        PullOverview {
            number: self.number,
            title: self.title,
            url: self.url,
            state,
            author: login(self.author),
            created_at_ms: at(self.created_at.as_deref()),
            additions: self.additions,
            deletions: self.deletions,
            changed_files: self.changed_files,
            commits,
            base_branch: self.base_ref_name,
            head_branch: self.head_ref_name,
            mergeable: match (state, self.mergeable.as_deref()) {
                (PrState::Open | PrState::Draft, Some("MERGEABLE")) => Some(true),
                (PrState::Open | PrState::Draft, Some("CONFLICTING")) => Some(false),
                _ => None,
            },
            review: review(self.review_decision.as_deref()),
            reviewers,
            assignees: self
                .assignees
                .map(Nodes::into_iter)
                .into_iter()
                .flatten()
                .map(|assignee| assignee.login)
                .collect(),
            labels: self
                .labels
                .map(Nodes::into_iter)
                .into_iter()
                .flatten()
                .map(|label| Label {
                    name: label.name,
                    color: label.color,
                })
                .collect(),
            milestone: self.milestone.map(|milestone| milestone.title),
            closing_issues: self
                .closing_issues_references
                .map(Nodes::into_iter)
                .into_iter()
                .flatten()
                .map(|issue| IssueRef {
                    number: issue.number,
                    title: issue.title,
                    url: issue.url,
                })
                .collect(),
            body: self.body,
            checks: checks_rollup,
            check_runs,
            activity,
            earlier_activity,
        }
    }
}

impl Context {
    fn into_check(self) -> Check {
        match self {
            Self::CheckRun {
                name,
                status,
                conclusion,
                details_url,
                check_suite,
            } => {
                let group = check_suite.and_then(|suite| {
                    suite
                        .workflow_run
                        .and_then(|run| run.workflow)
                        .or(suite.app)
                        .map(|named| named.name)
                });
                Check {
                    name,
                    group,
                    state: check_run_state(&status, conclusion.as_deref()),
                    url: details_url,
                }
            }
            Self::StatusContext {
                context,
                state,
                target_url,
            } => Check {
                name: context,
                group: None,
                state: status_state(&state),
                url: target_url,
            },
        }
    }
}

impl Item {
    fn into_activity(self) -> Option<Activity> {
        Some(match self {
            Self::IssueComment {
                author,
                created_at,
                body,
                url,
            } => Activity::Comment {
                author: login(author),
                at_ms: at(created_at.as_deref()),
                body,
                url,
            },
            Self::PullRequestReview {
                author,
                state,
                submitted_at,
                created_at,
                body,
                url,
                comments,
            } => {
                // A review not yet submitted is its author's alone.
                if state == "PENDING" {
                    return None;
                }
                Activity::Review {
                    author: login(author),
                    at_ms: at(submitted_at.or(created_at).as_deref()),
                    verdict: verdict(&state),
                    body,
                    comments: comments.map_or(0, |comments| comments.total_count),
                    url,
                }
            }
            Self::PullRequestCommit { commit } => Activity::Commit {
                author: commit
                    .author
                    .and_then(|author| login(author.user).or(author.name)),
                at_ms: at(commit.committed_date.as_deref()),
                oid: commit.oid,
                short_oid: commit.abbreviated_oid,
                headline: commit.message_headline,
            },
            Self::ReviewRequestedEvent {
                actor,
                created_at,
                requested_reviewer,
            } => Activity::ReviewRequested {
                actor: login(actor),
                at_ms: at(created_at.as_deref()),
                reviewer: requested_reviewer.and_then(Reviewable::name),
            },
            Self::ReadyForReviewEvent { actor, created_at } => Activity::ReadyForReview {
                actor: login(actor),
                at_ms: at(created_at.as_deref()),
            },
            Self::MergedEvent {
                actor,
                created_at,
                merge_ref_name,
            } => Activity::Merged {
                actor: login(actor),
                at_ms: at(created_at.as_deref()),
                into: merge_ref_name,
            },
            Self::ClosedEvent { actor, created_at } => Activity::Closed {
                actor: login(actor),
                at_ms: at(created_at.as_deref()),
            },
            Self::ReopenedEvent { actor, created_at } => Activity::Reopened {
                actor: login(actor),
                at_ms: at(created_at.as_deref()),
            },
            Self::Other => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Recorded from GitHub through gh 2.106.0 with this query's shape
    /// (2026-12-20): erykhad/oneiric#68, open, with three passing checks.
    const OPEN_WITH_CHECKS: &str = include_str!("../fixtures/graphql-pull-request-checks.json");
    /// The same day: erykhad/oneiric#11, merged, with a review among its
    /// commits.
    const MERGED_REVIEWED: &str = include_str!("../fixtures/graphql-pull-request-reviewed.json");
    /// Written by hand in GitHub's shape, for what the recordings lack:
    /// reviewers, a team, labels, a milestone, a closing issue, failing
    /// and running checks and a commit status, a pending review, a cut
    /// timeline and a timeline item this crate does not know.
    const PEOPLE_AND_CHECKS: &str = include_str!("../fixtures/graphql-pull-request-people.json");

    #[test]
    fn the_number_goes_in_typed_and_the_rest_as_strings() {
        let args = args(&Repo::new("octo", "app"), 131);
        assert!(args[3].starts_with("query=query($o: String!, $n: String!, $number: Int!)"));
        assert_eq!(
            args[4..],
            ["-f", "o=octo", "-f", "n=app", "-F", "number=131"]
        );
    }

    #[test]
    fn an_open_pull_request_comes_with_its_checks_and_links() {
        let pull = read(OPEN_WITH_CHECKS).unwrap().unwrap();
        assert_eq!(
            (pull.number, pull.state, pull.mergeable),
            (68, PrState::Open, Some(true))
        );
        assert_eq!(pull.author.as_deref(), Some("erykhad"));
        assert_eq!(
            (pull.base_branch.as_str(), pull.head_branch.as_str()),
            ("main", "t3/git-button")
        );
        assert_eq!(
            (pull.additions, pull.deletions, pull.changed_files),
            (3691, 53, 52)
        );
        assert_eq!(pull.checks, Some(Checks::Passing));
        let names: Vec<&str> = pull
            .check_runs
            .iter()
            .map(|check| check.name.as_str())
            .collect();
        assert_eq!(names, ["fmt", "deny", "windows"]);
        assert!(
            pull.check_runs
                .iter()
                .all(|check| check.state == CheckState::Passed
                    && check.group.as_deref() == Some("ci")
                    && check
                        .url
                        .as_deref()
                        .is_some_and(|url| url
                            .starts_with("https://github.com/erykhad/oneiric/actions/runs/")))
        );
        assert!(pull.body.starts_with("## Summary"), "{}", pull.body);
        assert!(
            matches!(pull.activity.first(), Some(Activity::Commit { short_oid, .. }) if short_oid == "f895f2b")
        );
    }

    #[test]
    fn a_merged_pull_request_comes_with_its_activity_in_order() {
        let pull = read(MERGED_REVIEWED).unwrap().unwrap();
        assert_eq!((pull.state, pull.mergeable), (PrState::Merged, None));
        assert!(!pull.earlier_activity);
        let kinds: Vec<&str> = pull
            .activity
            .iter()
            .map(|item| match item {
                Activity::Comment { .. } => "comment",
                Activity::Review { .. } => "review",
                Activity::Commit { .. } => "commit",
                Activity::Merged { .. } => "merged",
                Activity::Closed { .. } => "closed",
                _ => "other",
            })
            .collect();
        assert_eq!(kinds.first(), Some(&"commit"));
        assert_eq!(kinds[kinds.len() - 2..], ["merged", "closed"]);
        assert!(kinds.contains(&"review"));
        let review = pull
            .activity
            .iter()
            .find_map(|item| match item {
                Activity::Review {
                    author,
                    verdict,
                    body,
                    ..
                } => Some((author, verdict, body)),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            (review.0.as_deref(), *review.1),
            (Some("erykhad"), Verdict::Commented)
        );
        assert!(!review.2.is_empty());
        let times: Vec<u64> = pull
            .activity
            .iter()
            .filter_map(|item| match item {
                Activity::Commit { at_ms, .. } | Activity::Merged { at_ms, .. } => *at_ms,
                _ => None,
            })
            .collect();
        assert!(
            times.windows(2).all(|pair| pair[0] <= pair[1]),
            "oldest first"
        );
    }

    #[test]
    fn people_labels_and_issues_are_read_and_a_request_after_a_review_stands() {
        let answer = PEOPLE_AND_CHECKS;
        let pull = read(answer).unwrap().unwrap();
        assert_eq!(pull.mergeable, Some(false));
        assert_eq!(
            pull.reviewers,
            [
                Reviewer {
                    name: "ana-r".into(),
                    verdict: Verdict::Approved
                },
                Reviewer {
                    name: "mo-k".into(),
                    verdict: Verdict::Requested
                },
                Reviewer {
                    name: "backend".into(),
                    verdict: Verdict::Requested
                },
            ]
        );
        assert_eq!(pull.assignees, ["octocat"]);
        assert_eq!(
            pull.labels,
            [Label {
                name: "backend".into(),
                color: "1d76db".into()
            }]
        );
        assert_eq!(pull.milestone.as_deref(), Some("Q1 hardening"));
        assert_eq!(pull.closing_issues[0].number, 12);
        assert_eq!(pull.commits, 3);
        let states: Vec<(CheckState, Option<&str>)> = pull
            .check_runs
            .iter()
            .map(|check| (check.state, check.group.as_deref()))
            .collect();
        assert_eq!(
            states,
            [
                (CheckState::Failed, None),
                (CheckState::Pending, Some("Buildkite")),
                (CheckState::Passed, None)
            ]
        );
        assert_eq!(
            pull.activity.len(),
            2,
            "a pending review and an unknown item are left out"
        );
        assert!(pull.earlier_activity);
        assert!(
            matches!(&pull.activity[1], Activity::ReviewRequested { reviewer: Some(team), .. } if team == "backend")
        );
    }

    #[test]
    fn no_pull_request_by_that_number_is_none() {
        let answer = r#"{"data":{"repository":{"pullRequest":null}},"errors":[{"type":"NOT_FOUND","message":"Could not resolve to a PullRequest with the number of 999."}]}"#;
        assert_eq!(read(answer), Ok(None));
    }
}
