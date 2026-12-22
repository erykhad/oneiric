//! One pull request as GitHub's own page shows it: its state, people,
//! labels, description, checks and activity, read on demand for the one
//! pull request open in the Pull requests panel (ADR 0022).
//!
//! One query, by number, costs two points (checked against GitHub when it
//! was written). With the pull request come its repository's merge
//! settings, which say how it may be merged, and its newest open pull
//! requests, from which its stack is worked out ([`crate::Stack`]). Its
//! activity is the newest [`ACTIVITY`] items of its timeline that the panel shows (comments, reviews, commits, review
//! requests and its merging, closing and reopening), oldest first;
//! [`PullOverview::earlier_activity`] says whether older ones were left out.

use serde::Deserialize;

use crate::actions::{DiffSide, MergeMethod};
use crate::closing::{Issue, closed_by, same_repo};
use crate::diff::{DiffLine, last_lines};
use crate::pulls::{Checks, PrState, QueryError, Review};
use crate::remote::Repo;
use crate::run::Gh;
use crate::stack::{OPEN_PULLS, OpenPull, Stack, stack_of};
use crate::thread_pulls::{
    BranchRef, Count, GraphqlError, Login, checks, first_error, pr_state, review,
};
use crate::time::timestamp_ms;

/// How many timeline items, newest first, are read.
pub const ACTIVITY: usize = 100;
/// How many checks of its head commit are read.
const CHECKS: usize = 100;
/// How many reviewers, assignees, labels and closing issues are read.
const PEOPLE: usize = 20;
/// How many commits, newest first, and how many changed files are read.
const COMMITS: usize = 100;
const FILES: usize = 100;
/// How many review threads are read, how many comments of each, and how
/// many lines of the diff each comes with at least and at most.
const THREADS: usize = 100;
const REPLIES: usize = 30;
const EXCERPT: usize = 4;
const LONG_EXCERPT: usize = 12;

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
    /// How many comments it has, its reviews' included, as GitHub counts
    /// them.
    pub comments: u64,
    pub base_branch: String,
    /// The base branch's newest commit, unless it is gone. Not GitHub's
    /// `baseRefOid`, which stays as it was when the head was last pushed.
    pub base_oid: Option<String>,
    pub head_branch: String,
    /// The stack it sits in, while it is open and not alone.
    pub stack: Option<Stack>,
    /// Whether it merges cleanly; `None` while GitHub works it out or once
    /// it is merged or closed.
    pub mergeable: Option<bool>,
    pub merging: Merging,
    /// The user may change its title, description and what it closes.
    pub can_edit: bool,
    /// The user may change its people, labels and milestone.
    pub can_triage: bool,
    /// It is the user's own, which GitHub lets nobody approve themselves.
    pub own: bool,
    /// How many comments the user's review holds, while one is started and
    /// not submitted; only they see it.
    pub pending_review: Option<u32>,
    /// Its review threads, the user's own unsubmitted ones too.
    pub threads: Vec<ReviewThread>,
    /// How many of those others see are not resolved, and who started
    /// them, each once.
    pub unresolved_threads: u32,
    pub unresolved_from: Vec<String>,
    pub review: Option<Review>,
    /// Who reviewed it (each one's latest verdict) and who is asked to.
    pub reviewers: Vec<Reviewer>,
    pub assignees: Vec<String>,
    pub labels: Vec<Label>,
    pub milestone: Option<String>,
    /// The issues it closes when it merges: those GitHub links to it, and
    /// while it is open those of its repository its description says it
    /// closes, which GitHub links late, or not at all while it is based on
    /// another branch than the default one.
    pub closing_issues: Vec<IssueRef>,
    /// The branch it must be based on before some of those are linked, and
    /// so closed, when that is not the one it is based on.
    pub closing_waits_for: Option<String>,
    /// Its description, in GitHub's Markdown.
    pub body: String,
    /// Its head commit's checks, rolled up; `None` with no checks.
    pub checks: Option<Checks>,
    pub check_runs: Vec<Check>,
    /// Its commits, oldest first: the newest hundred.
    pub commit_log: Vec<Commit>,
    /// The files it changes: the first hundred.
    pub files: Vec<ChangedFile>,
    /// Those of them the user has marked as viewed since they last
    /// changed.
    pub viewed: Vec<String>,
    /// Its timeline, oldest first.
    pub activity: Vec<Activity>,
    /// Older timeline items were left out.
    pub earlier_activity: bool,
}

/// How a pull request may be merged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Merging {
    /// Its newest commit, which a merge names.
    pub head_oid: String,
    /// Why it cannot be merged now; `None` when it can.
    pub blocked: Option<MergeBlock>,
    /// The methods its repository allows, the user's own default first.
    pub methods: Vec<MergeMethod>,
    pub when_ready: WhenReady,
}

/// Why a pull request cannot be merged now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeBlock {
    /// The user may not write to its repository.
    NotPermitted,
    Draft,
    /// Pull request `number`, which it is based on, merges first: merged
    /// before it, this one goes into that one's branch. GitHub would let
    /// it if `mergeable`.
    StackedOn {
        number: u64,
        mergeable: bool,
    },
    Conflicts,
    /// Its branch must be brought up to date with its base first.
    Behind,
    /// Its repository's rules (reviews, checks) are not met.
    Requirements,
    /// GitHub has not worked it out yet.
    Checking,
    /// It is merged already.
    Merged,
    /// It is closed.
    Closed,
}

/// Whether GitHub merges it by itself once it can (auto-merge).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhenReady {
    On,
    Off,
    /// Its repository does not allow auto-merge.
    NotAllowed,
    /// It has nothing to wait for, or the user may not ask for it.
    Unavailable,
}

/// A commit of the pull request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    /// The author's login, else the name in the commit.
    pub author: Option<String>,
    pub at_ms: Option<u64>,
    pub oid: String,
    pub short_oid: String,
    pub headline: String,
}

/// A file the pull request changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedFile {
    pub path: String,
    /// Where it was renamed from, if that was read.
    pub from: Option<String>,
    pub additions: u64,
    pub deletions: u64,
    pub change: FileChange,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileChange {
    Added,
    Deleted,
    Modified,
    Renamed,
}

/// A thread a review started on lines of a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewThread {
    /// GitHub's id, which replying to it and resolving it name.
    pub id: String,
    pub path: String,
    /// It is about the whole file, so it has no line.
    pub on_file: bool,
    /// The last line it is on, in the file now; `None` once that line is
    /// gone.
    pub line: Option<u32>,
    /// The first, when it is on several.
    pub start_line: Option<u32>,
    pub side: DiffSide,
    pub resolved: bool,
    pub resolved_by: Option<String>,
    pub can_reply: bool,
    /// The user may resolve it, or open it again.
    pub can_resolve: bool,
    /// The lines it was started on, and some before them.
    pub excerpt: Vec<DiffLine>,
    /// Oldest first: the first thirty.
    pub comments: Vec<ThreadComment>,
    /// How many comments were left out.
    pub more_comments: u32,
}

impl ReviewThread {
    /// Nothing in it is submitted yet: only the user sees it.
    fn is_pending(&self) -> bool {
        self.comments.iter().all(|comment| comment.pending)
    }
}

/// A comment in a review thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadComment {
    pub id: String,
    pub author: Option<String>,
    pub at_ms: Option<u64>,
    /// In GitHub's Markdown.
    pub body: String,
    /// It is part of the user's review not yet submitted.
    pub pending: bool,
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
    /// Empty while GitHub has not linked it.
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
        /// The threads it started, by their ids.
        threads: Vec<String>,
        url: String,
    },
    Commit(Commit),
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
         repository(owner: $o, name: $n) {{ defaultBranchRef {{ name }} \
         mergeCommitAllowed squashMergeAllowed rebaseMergeAllowed autoMergeAllowed \
         viewerDefaultMergeMethod viewerPermission \
         open: pullRequests(states: OPEN, first: {OPEN_PULLS}, orderBy: {{field: CREATED_AT, direction: DESC}}) {{ \
         nodes {{ number title baseRefName headRefName isCrossRepository }} }} \
         pullRequest(number: $number) {{ \
         number title url state isDraft createdAt author {{ login }} body totalCommentsCount \
         additions deletions changedFiles baseRefName baseRef {{ target {{ oid }} }} headRefName isCrossRepository headRefOid mergeable mergeStateStatus reviewDecision \
         autoMergeRequest {{ enabledAt }} viewerCanEnableAutoMerge \
         log: commits(last: {COMMITS}) {{ nodes {{ commit {{ ...line }} }} }} \
         files(first: {FILES}) {{ nodes {{ path additions deletions changeType viewerViewedState }} }} \
         viewerCanUpdate viewerDidAuthor \
         pending: reviews(states: PENDING, first: 1) {{ nodes {{ comments {{ totalCount }} }} }} \
         reviewThreads(first: {THREADS}) {{ nodes {{ id isResolved path subjectType line startLine diffSide \
         viewerCanReply viewerCanResolve viewerCanUnresolve resolvedBy {{ login }} \
         started: comments(first: 1) {{ nodes {{ diffHunk pullRequestReview {{ id }} }} }} \
         comments(first: {REPLIES}) {{ totalCount nodes {{ id author {{ login }} createdAt body state }} }} }} }} \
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
         ... on PullRequestReview {{ id author {{ login }} state submittedAt createdAt body url comments {{ totalCount }} }} \
         ... on PullRequestCommit {{ commit {{ ...line }} }} \
         ... on ReviewRequestedEvent {{ actor {{ login }} createdAt requestedReviewer {{ __typename \
         ... on User {{ login }} ... on Team {{ name }} ... on Mannequin {{ login }} ... on Bot {{ login }} }} }} \
         ... on ReadyForReviewEvent {{ actor {{ login }} createdAt }} \
         ... on MergedEvent {{ actor {{ login }} createdAt mergeRefName }} \
         ... on ClosedEvent {{ actor {{ login }} createdAt }} \
         ... on ReopenedEvent {{ actor {{ login }} createdAt }} }} }} }} }} }} \
         fragment line on Commit {{ oid abbreviatedOid messageHeadline committedDate author {{ user {{ login }} name }} }}"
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
    let open: Vec<OpenPull> = repository
        .open
        .map(Nodes::into_iter)
        .into_iter()
        .flatten()
        .collect();
    let default_branch = repository.default_branch_ref.map(|branch| branch.name);
    let rules = repository.rules;
    Ok(repository.pull_request.map(|node| {
        let stack = node
            .as_open()
            .and_then(|ours| stack_of(&ours, &open, default_branch.as_deref()));
        node.into_overview(stack, &rules, default_branch.as_deref())
    }))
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
    open: Option<Nodes<OpenPull>>,
    default_branch_ref: Option<BranchRef>,
    #[serde(flatten)]
    rules: MergeRules,
}

/// How the repository lets the user merge.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MergeRules {
    #[serde(default)]
    merge_commit_allowed: bool,
    #[serde(default)]
    squash_merge_allowed: bool,
    #[serde(default)]
    rebase_merge_allowed: bool,
    #[serde(default)]
    auto_merge_allowed: bool,
    viewer_default_merge_method: Option<String>,
    viewer_permission: Option<String>,
}

impl MergeRules {
    /// The methods allowed, the user's own default first.
    fn methods(&self) -> Vec<MergeMethod> {
        let default = match self.viewer_default_merge_method.as_deref() {
            Some("SQUASH") => Some(MergeMethod::Squash),
            Some("MERGE") => Some(MergeMethod::Merge),
            Some("REBASE") => Some(MergeMethod::Rebase),
            _ => None,
        };
        let mut methods: Vec<MergeMethod> = [
            (self.squash_merge_allowed, MergeMethod::Squash),
            (self.merge_commit_allowed, MergeMethod::Merge),
            (self.rebase_merge_allowed, MergeMethod::Rebase),
        ]
        .into_iter()
        .filter_map(|(allowed, method)| allowed.then_some(method))
        .collect();
        // Stable: the others keep their order.
        methods.sort_by_key(|method| Some(*method) != default);
        methods
    }

    /// The user may label, assign and ask for reviews.
    fn may_triage(&self) -> bool {
        self.may_merge() || self.viewer_permission.as_deref() == Some("TRIAGE")
    }

    fn may_merge(&self) -> bool {
        matches!(
            self.viewer_permission.as_deref(),
            Some("ADMIN" | "MAINTAIN" | "WRITE")
        )
    }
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
    #[serde(default)]
    is_cross_repository: bool,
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
    base_ref: Option<BaseRef>,
    head_ref_name: String,
    #[serde(default)]
    head_ref_oid: String,
    #[serde(default)]
    total_comments_count: Option<u64>,
    mergeable: Option<String>,
    merge_state_status: Option<String>,
    auto_merge_request: Option<serde::de::IgnoredAny>,
    #[serde(default)]
    viewer_can_enable_auto_merge: bool,
    log: Option<Nodes<LoggedCommit>>,
    files: Option<Nodes<FileNode>>,
    review_threads: Option<Nodes<ThreadNode>>,
    #[serde(default)]
    viewer_can_update: bool,
    #[serde(default)]
    viewer_did_author: bool,
    pending: Option<Nodes<PendingReview>>,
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
struct BaseRef {
    target: Option<Target>,
}

#[derive(Deserialize)]
struct Target {
    oid: String,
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
struct LoggedCommit {
    commit: TimelineCommit,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileNode {
    path: String,
    #[serde(default)]
    additions: u64,
    #[serde(default)]
    deletions: u64,
    #[serde(default)]
    change_type: String,
    viewer_viewed_state: Option<String>,
}

#[derive(Deserialize)]
struct PendingReview {
    comments: Option<Count>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ThreadNode {
    #[serde(default)]
    id: String,
    #[serde(default)]
    is_resolved: bool,
    path: String,
    subject_type: Option<String>,
    line: Option<u32>,
    start_line: Option<u32>,
    #[serde(default)]
    diff_side: String,
    #[serde(default)]
    viewer_can_reply: bool,
    #[serde(default)]
    viewer_can_resolve: bool,
    #[serde(default)]
    viewer_can_unresolve: bool,
    resolved_by: Option<Login>,
    started: Option<Nodes<StartNode>>,
    comments: Option<ThreadComments>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StartNode {
    #[serde(default)]
    diff_hunk: String,
    pull_request_review: Option<ReviewId>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ThreadComments {
    #[serde(default)]
    total_count: u32,
    #[serde(default = "Vec::new")]
    nodes: Vec<Option<ThreadCommentNode>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ThreadCommentNode {
    #[serde(default)]
    id: String,
    author: Option<Login>,
    created_at: Option<String>,
    #[serde(default)]
    body: String,
    #[serde(default)]
    state: String,
}

#[derive(Deserialize)]
struct ReviewId {
    id: String,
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
        #[serde(default)]
        id: String,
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

fn file_change(change: &str) -> FileChange {
    match change {
        "ADDED" | "COPIED" => FileChange::Added,
        "DELETED" => FileChange::Deleted,
        "RENAMED" => FileChange::Renamed,
        _ => FileChange::Modified,
    }
}

impl TimelineCommit {
    fn into_commit(self) -> Commit {
        Commit {
            author: self
                .author
                .and_then(|author| login(author.user).or(author.name)),
            at_ms: at(self.committed_date.as_deref()),
            oid: self.oid,
            short_oid: self.abbreviated_oid,
            headline: self.message_headline,
        }
    }
}

impl ThreadNode {
    /// The review that started it, and the thread.
    fn into_thread(self) -> (Option<String>, ReviewThread) {
        let started = self
            .started
            .map(Nodes::into_iter)
            .into_iter()
            .flatten()
            .next();
        let (review, hunk) = match started {
            Some(started) => (
                started.pull_request_review.map(|review| review.id),
                started.diff_hunk,
            ),
            None => (None, String::new()),
        };
        let (total, nodes) = match self.comments {
            Some(comments) => (comments.total_count, comments.nodes),
            None => (0, Vec::new()),
        };
        let comments: Vec<ThreadComment> = nodes
            .into_iter()
            .flatten()
            .map(|comment| ThreadComment {
                id: comment.id,
                author: login(comment.author),
                at_ms: at(comment.created_at.as_deref()),
                body: comment.body,
                pending: comment.state == "PENDING",
            })
            .collect();
        // GitHub puts one about the whole file on line 1.
        let on_file = self.subject_type.as_deref() == Some("FILE");
        let (start_line, line) = if on_file {
            (None, None)
        } else {
            (self.start_line, self.line)
        };
        // Every line it is on, up to a point.
        let lines = match (start_line, line) {
            (Some(start), Some(end)) => end.saturating_sub(start) as usize + 1,
            _ => 1,
        };
        let thread = ReviewThread {
            id: self.id,
            path: self.path,
            on_file,
            line,
            start_line,
            side: DiffSide::named(&self.diff_side),
            resolved: self.is_resolved,
            resolved_by: login(self.resolved_by),
            can_reply: self.viewer_can_reply,
            can_resolve: self.viewer_can_resolve || self.viewer_can_unresolve,
            excerpt: last_lines(&hunk, lines.clamp(EXCERPT, LONG_EXCERPT)),
            more_comments: total.saturating_sub(u32::try_from(comments.len()).unwrap_or(u32::MAX)),
            comments,
        };
        (review, thread)
    }
}

impl Node {
    /// It as its stack needs it; `None` once it is merged or closed.
    fn as_open(&self) -> Option<OpenPull> {
        (self.state == "OPEN").then(|| OpenPull {
            number: self.number,
            title: self.title.clone(),
            base_ref_name: self.base_ref_name.clone(),
            head_ref_name: self.head_ref_name.clone(),
            is_cross_repository: self.is_cross_repository,
        })
    }

    /// How it may be merged under `rules`.
    fn merging(&self, state: PrState, stack: Option<&Stack>, rules: &MergeRules) -> Merging {
        let done = match state {
            PrState::Merged => Some(MergeBlock::Merged),
            PrState::Closed => Some(MergeBlock::Closed),
            PrState::Open | PrState::Draft => None,
        };
        let under = stack.and_then(|stack| stack.under(self.number));
        let methods = rules.methods();
        let blocked = if done.is_some() {
            done
        } else if !rules.may_merge() || methods.is_empty() {
            Some(MergeBlock::NotPermitted)
        } else if state == PrState::Draft {
            Some(MergeBlock::Draft)
        } else {
            let blocked = match self.merge_state_status.as_deref() {
                // Unstable: a check that is not required fails or runs.
                Some("CLEAN" | "HAS_HOOKS" | "UNSTABLE") => None,
                Some("DIRTY") => Some(MergeBlock::Conflicts),
                Some("BEHIND") => Some(MergeBlock::Behind),
                Some("BLOCKED") => Some(MergeBlock::Requirements),
                Some("DRAFT") => Some(MergeBlock::Draft),
                _ => Some(MergeBlock::Checking),
            };
            match under {
                Some(under) => Some(MergeBlock::StackedOn {
                    number: under.number,
                    mergeable: blocked.is_none(),
                }),
                None => blocked,
            }
        };
        let when_ready = if self.auto_merge_request.is_some() {
            WhenReady::On
        } else if !rules.auto_merge_allowed {
            WhenReady::NotAllowed
        } else if self.viewer_can_enable_auto_merge && under.is_none() {
            WhenReady::Off
        } else {
            // One based on another would merge into that one's branch
            // without waiting for it.
            WhenReady::Unavailable
        };
        Merging {
            head_oid: self.head_ref_oid.clone(),
            blocked,
            methods,
            when_ready,
        }
    }

    /// The issues it closes, and the branch it must be based on first for
    /// all of them to be, if it is not.
    fn closes(&mut self, default_branch: Option<&str>) -> (Vec<IssueRef>, Option<String>) {
        let mut issues: Vec<IssueRef> = self
            .closing_issues_references
            .take()
            .map(Nodes::into_iter)
            .into_iter()
            .flatten()
            .map(|issue| IssueRef {
                number: issue.number,
                title: issue.title,
                url: issue.url,
            })
            .collect();
        let home = self
            .url
            .strip_suffix(&format!("/pull/{}", self.number))
            .and_then(Repo::from_remote_url);
        let (Some(home), "OPEN") = (home, self.state.as_str()) else {
            return (issues, None);
        };
        let linked = issues.len();
        for Issue { repo, number } in closed_by(&self.body, &home) {
            // Another repository's is not known to be there at all.
            let page = format!(
                "https://github.com/{}/{}/issues/{number}",
                home.owner, home.name
            );
            if same_repo(&repo, &home)
                && !issues
                    .iter()
                    .any(|known| known.url.eq_ignore_ascii_case(&page))
            {
                issues.push(IssueRef {
                    number,
                    title: String::new(),
                    url: page,
                });
            }
        }
        let waits = default_branch
            .filter(|default| issues.len() > linked && *default != self.base_ref_name)
            .map(str::to_owned);
        (issues, waits)
    }

    fn into_overview(
        mut self,
        stack: Option<Stack>,
        rules: &MergeRules,
        default_branch: Option<&str>,
    ) -> PullOverview {
        let state = pr_state(&self.state, self.is_draft);
        let (closing_issues, closing_waits_for) = self.closes(default_branch);
        let merging = self.merging(state, stack.as_ref(), rules);
        let threads: Vec<(Option<String>, ReviewThread)> = self
            .review_threads
            .map(Nodes::into_iter)
            .into_iter()
            .flatten()
            .map(ThreadNode::into_thread)
            .collect();
        let mut unresolved_threads = 0;
        let mut unresolved_from: Vec<String> = Vec::new();
        for (_, thread) in threads
            .iter()
            .filter(|(_, thread)| !thread.resolved && !thread.is_pending())
        {
            unresolved_threads += 1;
            if let Some(author) = thread
                .comments
                .first()
                .and_then(|first| first.author.as_ref())
                && !unresolved_from.contains(author)
            {
                unresolved_from.push(author.clone());
            }
        }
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
                    .filter_map(|item| item.into_activity(&threads))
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
        let files: Vec<FileNode> = self
            .files
            .map(Nodes::into_iter)
            .into_iter()
            .flatten()
            .collect();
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
            comments: self.total_comments_count.unwrap_or_default(),
            base_branch: self.base_ref_name,
            base_oid: self
                .base_ref
                .and_then(|base| base.target)
                .map(|target| target.oid),
            head_branch: self.head_ref_name,
            stack,
            merging,
            can_edit: self.viewer_can_update,
            can_triage: rules.may_triage(),
            own: self.viewer_did_author,
            pending_review: self
                .pending
                .map(Nodes::into_iter)
                .into_iter()
                .flatten()
                .next()
                .map(|review| review.comments.map_or(0, |comments| comments.total_count)),
            threads: threads.into_iter().map(|(_, thread)| thread).collect(),
            unresolved_threads,
            unresolved_from,
            commit_log: self
                .log
                .map(Nodes::into_iter)
                .into_iter()
                .flatten()
                .map(|logged| logged.commit.into_commit())
                .collect(),
            viewed: files
                .iter()
                .filter(|file| file.viewer_viewed_state.as_deref() == Some("VIEWED"))
                .map(|file| file.path.clone())
                .collect(),
            files: files
                .into_iter()
                .map(|file| ChangedFile {
                    path: file.path,
                    from: None,
                    additions: file.additions,
                    deletions: file.deletions,
                    change: file_change(&file.change_type),
                })
                .collect(),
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
            closing_issues,
            closing_waits_for,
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
    /// The item; a review names those of `threads` it started.
    fn into_activity(self, threads: &[(Option<String>, ReviewThread)]) -> Option<Activity> {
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
                id,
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
                let started: Vec<String> = threads
                    .iter()
                    .filter(|(review, _)| review.as_deref() == Some(id.as_str()))
                    .map(|(_, thread)| thread.id.clone())
                    .collect();
                // A reply is a review of its own to GitHub; here it shows
                // in its thread. With threads left out, it may not.
                if state == "COMMENTED"
                    && body.trim().is_empty()
                    && started.is_empty()
                    && threads.len() < THREADS
                {
                    return None;
                }
                Activity::Review {
                    author: login(author),
                    at_ms: at(submitted_at.or(created_at).as_deref()),
                    verdict: verdict(&state),
                    body,
                    comments: comments.map_or(0, |comments| comments.total_count),
                    threads: started,
                    url,
                }
            }
            Self::PullRequestCommit { commit } => Activity::Commit(commit.into_commit()),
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
    /// (2026-12-21): erykhad/oneiric#75, open, stacked on #73, with three
    /// passing checks.
    const OPEN_AND_STACKED: &str = include_str!("../fixtures/graphql-pull-request-stacked.json");
    /// The same day: erykhad/oneiric#11, merged, with a review and its
    /// threads among its commits.
    const MERGED_REVIEWED: &str = include_str!("../fixtures/graphql-pull-request-reviewed.json");
    /// Written by hand in GitHub's shape, for what the recordings lack:
    /// reviewers, a team, labels, a milestone, a closing issue, failing
    /// and running checks and a commit status, unresolved threads, unmet
    /// merge requirements, a pending review, a cut timeline and a timeline
    /// item this crate does not know.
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
        let pull = read(OPEN_AND_STACKED).unwrap().unwrap();
        assert_eq!(
            (pull.number, pull.state, pull.mergeable),
            (75, PrState::Open, Some(false))
        );
        assert_eq!(pull.author.as_deref(), Some("erykhad"));
        assert_eq!(
            (pull.base_branch.as_str(), pull.head_branch.as_str()),
            ("t3/github-foundation", "t3/pr-panel")
        );
        assert_eq!((pull.changed_files, pull.files.len()), (65, 65));
        assert_eq!((pull.commits, pull.commit_log.len()), (2, 2));
        assert_eq!(pull.commit_log[1].short_oid, "1b8ae58");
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
            matches!(pull.activity.first(), Some(Activity::Commit(commit)) if commit.short_oid == "751c6fa")
        );
    }

    /// The pull request it is based on merges first, whatever else GitHub
    /// says of it.
    #[test]
    fn a_stacked_pull_request_waits_for_the_one_under_it() {
        let pull = read(OPEN_AND_STACKED).unwrap().unwrap();
        let stack = pull.stack.unwrap();
        assert_eq!(stack.base, "main");
        let numbers: Vec<u64> = stack.pulls.iter().map(|pull| pull.number).collect();
        assert_eq!(numbers, [73, 75]);
        assert_eq!(
            pull.merging,
            Merging {
                head_oid: "1b8ae58cf58f7997f78e8d61e3b7a1743c33a2b4".into(),
                blocked: Some(MergeBlock::StackedOn {
                    number: 73,
                    // It has conflicts besides.
                    mergeable: false,
                }),
                methods: vec![MergeMethod::Merge, MergeMethod::Squash, MergeMethod::Rebase],
                when_ready: WhenReady::NotAllowed,
            }
        );
    }

    /// What GitHub says of the pull request, and what it means for a
    /// merge.
    #[test]
    fn whether_it_can_be_merged_follows_githubs_merge_state() {
        let merging = |change: &dyn Fn(&mut serde_json::Value)| {
            let mut answer: serde_json::Value = serde_json::from_str(PEOPLE_AND_CHECKS).unwrap();
            change(&mut answer["data"]["repository"]);
            read(&answer.to_string()).unwrap().unwrap().merging
        };
        let blocked = |state: &str| {
            merging(&|repository| repository["pullRequest"]["mergeStateStatus"] = state.into())
                .blocked
        };
        assert_eq!(blocked("CLEAN"), None);
        assert_eq!(
            blocked("UNSTABLE"),
            None,
            "only a check that is not required"
        );
        assert_eq!(blocked("BLOCKED"), Some(MergeBlock::Requirements));
        assert_eq!(blocked("DIRTY"), Some(MergeBlock::Conflicts));
        assert_eq!(blocked("BEHIND"), Some(MergeBlock::Behind));
        assert_eq!(blocked("UNKNOWN"), Some(MergeBlock::Checking));

        let as_is = merging(&|_| {});
        assert_eq!(as_is.methods, [MergeMethod::Merge, MergeMethod::Squash]);
        assert_eq!(as_is.when_ready, WhenReady::Off);
        let reader = merging(&|repository| repository["viewerPermission"] = "READ".into());
        assert_eq!(reader.blocked, Some(MergeBlock::NotPermitted));
        let draft = merging(&|repository| repository["pullRequest"]["isDraft"] = true.into());
        assert_eq!(draft.blocked, Some(MergeBlock::Draft));
        let waiting = merging(&|repository| {
            repository["pullRequest"]["autoMergeRequest"] =
                serde_json::json!({ "enabledAt": "2026-12-20T00:28:16Z" });
        });
        assert_eq!(waiting.when_ready, WhenReady::On);
        let closed = merging(&|repository| repository["pullRequest"]["state"] = "CLOSED".into());
        assert_eq!(closed.blocked, Some(MergeBlock::Closed));
    }

    /// A review names the threads it started; the user's own, not yet
    /// submitted, count as nobody else's.
    #[test]
    fn review_threads_come_with_their_review_and_the_unresolved_are_counted() {
        let pull = read(PEOPLE_AND_CHECKS).unwrap().unwrap();
        assert_eq!(pull.unresolved_threads, 2);
        assert_eq!(pull.unresolved_from, ["ana-r"]);
        let Activity::Review { threads, .. } = &pull.activity[1] else {
            panic!("expected the review, got {:?}", pull.activity[1]);
        };
        assert_eq!(*threads, ["PRRT_1", "PRRT_2"]);
        let first = &pull.threads[0];
        assert_eq!(
            (
                first.path.as_str(),
                first.start_line,
                first.line,
                first.side
            ),
            ("src/export.ts", Some(20), Some(21), DiffSide::New)
        );
        assert!(first.can_reply && first.can_resolve);
        assert_eq!(first.comments[1].body, "Agreed.");
        assert_eq!(first.more_comments, 1);
        let excerpt: Vec<(Option<u32>, &str)> = first
            .excerpt
            .iter()
            .map(|line| (line.new, line.text.as_str()))
            .collect();
        assert_eq!(
            excerpt,
            [
                (Some(18), "a"),
                (Some(19), "b"),
                (Some(20), "c"),
                (Some(21), "rateLimit()")
            ]
        );
        assert_eq!(pull.threads[1].line, None, "its line is gone");
        assert_eq!(pull.threads[2].resolved_by.as_deref(), Some("mo-k"));
        let pending = &pull.threads[3];
        assert!(pending.comments[0].pending);
        assert_eq!(pull.pending_review, Some(1));
        assert_eq!(pull.viewed, ["src/export.ts"]);
        assert!(pull.can_edit && pull.can_triage && !pull.own);
        assert_eq!(pull.comments, 4);
        let files: Vec<(FileChange, u64)> = pull
            .files
            .iter()
            .map(|file| (file.change, file.additions))
            .collect();
        assert_eq!(
            files,
            [
                (FileChange::Modified, 3),
                (FileChange::Added, 134),
                (FileChange::Renamed, 0)
            ]
        );
    }

    #[test]
    fn a_merged_pull_request_comes_with_its_activity_in_order() {
        let pull = read(MERGED_REVIEWED).unwrap().unwrap();
        assert_eq!((pull.state, pull.mergeable), (PrState::Merged, None));
        assert_eq!(pull.merging.blocked, Some(MergeBlock::Merged));
        assert_eq!(pull.stack, None);
        assert!(!pull.earlier_activity);
        let kinds: Vec<&str> = pull
            .activity
            .iter()
            .map(|item| match item {
                Activity::Comment { .. } => "comment",
                Activity::Review { .. } => "review",
                Activity::Commit(_) => "commit",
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
                    threads,
                    ..
                } => Some((author, verdict, body, threads.len())),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            (review.0.as_deref(), *review.1),
            (Some("erykhad"), Verdict::Commented)
        );
        assert!(!review.2.is_empty());
        assert_eq!(review.3, 6, "every thread is the one review's");
        let times: Vec<u64> = pull
            .activity
            .iter()
            .filter_map(|item| match item {
                Activity::Commit(commit) => commit.at_ms,
                Activity::Merged { at_ms, .. } => *at_ms,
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
        assert_eq!(pull.mergeable, Some(true));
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
        assert_eq!(pull.closing_waits_for, None, "GitHub links it");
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
            3,
            "a pending review and an unknown item are left out"
        );
        assert!(pull.earlier_activity);
        assert!(
            matches!(&pull.activity[2], Activity::ReviewRequested { reviewer: Some(team), .. } if team == "backend")
        );
    }

    /// GitHub links an issue only once the pull request is based on the
    /// default branch; until then its description says what it will close.
    #[test]
    fn an_issue_the_description_closes_shows_before_github_links_it() {
        let closes = |change: &dyn Fn(&mut serde_json::Value)| {
            let mut answer: serde_json::Value = serde_json::from_str(PEOPLE_AND_CHECKS).unwrap();
            let pull = &mut answer["data"]["repository"]["pullRequest"];
            pull["closingIssuesReferences"]["nodes"] = serde_json::json!([]);
            pull["body"] = "Closes #12\n\nFixes a/b#3".into();
            change(pull);
            let pull = read(&answer.to_string()).unwrap().unwrap();
            let issues: Vec<String> = pull.closing_issues.into_iter().map(|one| one.url).collect();
            (issues, pull.closing_waits_for)
        };
        let page = "https://github.com/octo/app/issues/12".to_owned();
        assert_eq!(
            closes(&|_| {}),
            (vec![page.clone()], Some("main".to_owned()))
        );
        assert_eq!(
            closes(&|pull| pull["baseRefName"] = "main".into()),
            (vec![page], None),
            "soon"
        );
        assert_eq!(
            closes(&|pull| pull["state"] = "MERGED".into()),
            (Vec::new(), None)
        );
    }

    /// GitHub says line 1 of a thread about a whole file.
    #[test]
    fn a_thread_about_a_file_is_on_no_line() {
        let mut answer: serde_json::Value = serde_json::from_str(PEOPLE_AND_CHECKS).unwrap();
        answer["data"]["repository"]["pullRequest"]["reviewThreads"]["nodes"][2]["subjectType"] =
            "FILE".into();
        let pull = read(&answer.to_string()).unwrap().unwrap();
        assert!(pull.threads[2].on_file && pull.threads[2].line.is_none());
        assert!(!pull.threads[1].on_file);
    }

    #[test]
    fn no_pull_request_by_that_number_is_none() {
        let answer = r#"{"data":{"repository":{"pullRequest":null}},"errors":[{"type":"NOT_FOUND","message":"Could not resolve to a PullRequest with the number of 999."}]}"#;
        assert_eq!(read(answer), Ok(None));
    }
}
