//! The Pull requests panel (ADR 0022): the pull requests of the thread a
//! client shows, opened from the branches it works on, the one pull
//! request it opens, as GitHub's own page shows it, and what the client
//! does to it ([`WirePullRequestAction`]).
//!
//! The daemon reads them through the user's `gh` for one connection only
//! while it follows them (`watch_pull_requests`): at once, then every
//! minute, and at once on `refresh_pull_requests`. Like the threads' pull
//! requests (ADR 0020) they are observed, not recorded: no event, no
//! `seq`, and each message replaces the last.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::git::WireChangedFile;
use crate::github::{WireChecks, WirePullRequestState, WireReviewDecision};

/// A thread's pull requests, as the panel lists them: those opened from
/// the branches it works on. For a thread with its own worktree these are
/// all the branches checked out there so far; for one in its project's
/// folder, which other threads share, the branch checked out now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WirePullRequestList {
    /// The GitHub repository its branches are pushed to; left out when
    /// they are not (no project, no git, no remote on github.com, a
    /// detached head), and then the list is empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<WireGithubRepository>,
    /// Newest first, open, merged and closed alike.
    pub pull_requests: Vec<WireListedPullRequest>,
    /// When they were last read, in milliseconds since the Unix epoch;
    /// `null` before they have been.
    pub read_at_ms: Option<u64>,
    /// The last read failed, and why, for people; the list is as read at
    /// `read_at_ms`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

/// A repository on GitHub.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireGithubRepository {
    pub owner: String,
    pub name: String,
}

/// A pull request of the thread's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireListedPullRequest {
    /// Its branch is the one checked out where the thread works.
    pub checked_out: bool,
    pub pull_request: WirePullRequestSummary,
}

/// A pull request as a list row shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WirePullRequestSummary {
    pub number: u64,
    pub title: String,
    /// Its page on GitHub.
    pub url: String,
    pub state: WirePullRequestState,
    /// Its author's login; left out for a deleted account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// When it was opened, in milliseconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<WireReviewDecision>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checks: Option<WireChecks>,
    /// How many of its head commit's checks failed.
    pub failing_checks: u32,
    /// How many comments its conversation has.
    pub comments: u32,
    pub base_branch: String,
    pub head_branch: String,
}

/// One pull request as the panel shows it open.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WirePullRequestView {
    /// It, as last read; left out before it has been, or when GitHub has
    /// no pull request by that number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<WirePullRequestOverview>,
    /// When it was last read, in milliseconds since the Unix epoch;
    /// `null` before it has been.
    pub read_at_ms: Option<u64>,
    /// The last read failed (or found no such pull request), and why, for
    /// people.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

/// A pull request in full.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WirePullRequestOverview {
    /// The repository it is in, which an action on it names.
    pub repository: WireGithubRepository,
    pub number: u64,
    pub title: String,
    pub url: String,
    pub state: WirePullRequestState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at_ms: Option<u64>,
    pub additions: u64,
    pub deletions: u64,
    pub changed_files: u64,
    pub commits: u64,
    /// How many comments it has, its reviews' included, as GitHub counts
    /// them.
    pub comments: u64,
    pub base_branch: String,
    pub head_branch: String,
    /// The stack it sits in, while it is open and not alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stack: Option<WirePullRequestStack>,
    /// Whether it merges into its base cleanly; left out while GitHub
    /// works it out, and once it is merged or closed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mergeable: Option<bool>,
    pub merging: WireMerging,
    /// The user may change its description and what it closes.
    pub can_edit: bool,
    /// The user may change its people, labels and milestone.
    pub can_triage: bool,
    /// It is the user's own, which GitHub lets nobody approve themselves.
    pub own: bool,
    /// How many comments the user's review holds, while one is started and
    /// not submitted; only they see it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_review: Option<u32>,
    /// Its review threads: the first hundred, the user's own unsubmitted
    /// ones too.
    pub threads: Vec<WireReviewThread>,
    /// How many of those others see are not resolved, and the logins that
    /// started them, each once.
    pub unresolved_threads: u32,
    pub unresolved_from: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<WireReviewDecision>,
    /// Who reviewed it (each one's latest verdict), then who is asked to.
    pub reviewers: Vec<WireReviewer>,
    pub assignees: Vec<String>,
    pub labels: Vec<WireLabel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub milestone: Option<String>,
    /// The issues it closes when it merges, those its description names
    /// before GitHub has linked them among them.
    pub closing_issues: Vec<WireIssueRef>,
    /// The branch it must be based on before all of those are closed, when
    /// that is not the one it is based on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closing_waits_for: Option<String>,
    /// Its description, in GitHub's Markdown.
    pub body: String,
    /// Its head commit's checks, rolled up; left out with no checks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checks: Option<WireChecks>,
    pub check_runs: Vec<WireCheck>,
    /// Its commits, oldest first: the newest hundred.
    pub commit_log: Vec<WirePullRequestCommit>,
    /// The files it changes against its base: the first hundred.
    pub files: Vec<WireChangedFile>,
    /// Those of them the user has marked as viewed since they last
    /// changed.
    pub viewed: Vec<String>,
    /// Its timeline, oldest first: the newest hundred items.
    pub activity: Vec<WireActivity>,
    /// Older timeline items were left out (GitHub's page shows them).
    pub earlier_activity: bool,
}

/// Open pull requests, each merging into the branch of the one before.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WirePullRequestStack {
    /// The branch the lowest merges into.
    pub base: String,
    /// From the lowest up, the pull request the stack is for among them.
    pub pull_requests: Vec<WireStackedPullRequest>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireStackedPullRequest {
    pub number: u64,
    pub title: String,
}

/// How a pull request may be merged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireMerging {
    /// Its newest commit: what a merge names, so one pushed since the
    /// client read it is not merged unseen.
    pub head_oid: String,
    /// Why it cannot be merged now; left out when it can.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked: Option<WireMergeBlock>,
    /// The methods its repository allows, the user's own default first.
    pub methods: Vec<WireMergeMethod>,
    pub when_ready: WireMergeWhenReady,
}

/// Why a pull request should not or cannot be merged now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum WireMergeBlock {
    /// The user may not write to its repository.
    NotPermitted,
    Draft,
    /// Pull request `number`, which it is based on, should merge first:
    /// merged before it, this one goes into that one's branch. With
    /// `mergeable`, GitHub lets it all the same.
    StackedOn {
        number: u64,
        mergeable: bool,
    },
    Conflicts,
    /// Its branch must be brought up to date with its base first.
    Behind,
    /// Its repository's rules (reviews, checks) are not met.
    Requirements,
    /// GitHub has not worked it out yet; the daemon asks again soon.
    Checking,
    /// It is merged already.
    Merged,
    /// It is closed.
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireMergeMethod {
    Merge,
    Squash,
    Rebase,
}

/// Whether GitHub merges a pull request by itself once it can
/// (auto-merge).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireMergeWhenReady {
    On,
    Off,
    /// Its repository does not allow it.
    NotAllowed,
    /// There is nothing to wait for, or the user may not ask for it.
    Unavailable,
}

/// What a client does to a pull request, on the user's GitHub login.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WirePullRequestAction {
    /// Comment `body`, in GitHub's Markdown, on its conversation. A blank
    /// one is refused.
    Comment {
        body: String,
    },
    /// Close it without merging, then comment `body` unless it is blank.
    Close {
        body: String,
    },
    /// Merge it now; refused if `head_oid` (its `merging`'s) is no longer
    /// its newest commit.
    Merge {
        method: WireMergeMethod,
        head_oid: String,
    },
    /// Have GitHub merge it by itself once it can.
    MergeWhenReady {
        method: WireMergeMethod,
        head_oid: String,
    },
    /// Do not have GitHub merge it by itself after all.
    CancelMergeWhenReady,
    /// Make `body` its description; refused if that is no longer `was`,
    /// the one the client showed.
    Describe {
        body: String,
        was: String,
    },
    /// Add `add` to a detail and take `remove` out, each an option's `id`
    /// (`pull_request_options`). A milestone is one or none.
    SetDetails {
        field: WireDetailField,
        add: Vec<String>,
        remove: Vec<String>,
    },
    /// Answer review thread `thread`. A blank one is refused.
    Reply {
        thread: String,
        body: String,
    },
    /// Resolve review thread `thread`, or open it again.
    Resolve {
        thread: String,
        resolved: bool,
    },
    /// Comment on lines of its diff (`pull_request_changes`, as of
    /// `head_oid`): at once, or, with `in_review`, as part of the user's
    /// review, started if there is none. At once is refused while one is.
    CommentOnLines {
        lines: WireLineRange,
        body: String,
        head_oid: String,
        in_review: bool,
    },
    /// Start a review with nothing in it yet.
    StartReview {
        head_oid: String,
    },
    /// Submit the user's review, or, with none started, one that says only
    /// this.
    SubmitReview {
        event: WireReviewEvent,
        body: String,
        head_oid: String,
    },
    /// Throw the user's unsubmitted review away, its comments too.
    DiscardReview,
    /// Change a comment of the user's in a review thread.
    EditReviewComment {
        comment: String,
        body: String,
    },
    DeleteReviewComment {
        comment: String,
    },
    /// Mark a file it changes as viewed, or not.
    MarkViewed {
        path: String,
        viewed: bool,
    },
}

/// A detail that is picked from a list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireDetailField {
    Reviewers,
    Assignees,
    Labels,
    Milestone,
    /// The issues it closes when it merges, by closing keywords in its
    /// description.
    Issues,
}

/// What a detail of a pull request can be set to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireDetailOptions {
    /// Those set now first.
    pub options: Vec<WireDetailOption>,
    /// The repository has more than are listed.
    pub more: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireDetailOption {
    /// What `set_details` names.
    pub id: String,
    /// A login, a team's or label's name, a title.
    pub name: String,
    /// A person's name, a label's description, an issue's number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// A label's colour: six hex digits, no `#`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// It is set now.
    pub chosen: bool,
}

/// What a review says of the pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireReviewEvent {
    Approve,
    RequestChanges,
    Comment,
}

/// Lines of a pull request's diff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireLineRange {
    pub path: String,
    /// The last line.
    pub end: WireLineSpot,
    /// The first, when there are several.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<WireLineSpot>,
}

/// A line by its number on one side of the diff.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireLineSpot {
    pub side: WireDiffSide,
    pub line: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireDiffSide {
    /// Before the change: a deleted line.
    Old,
    /// After it.
    New,
}

/// What a pull request changes, line by line, to a client that asks for it
/// (`watch_pull_requests` with `changes`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WirePullRequestChanges {
    /// The commit it is as of, which a comment on its lines names.
    pub head_oid: String,
    /// The first three hundred.
    pub files: Vec<WireFileDiff>,
    /// It may change more files than are listed.
    pub more: bool,
    /// Those of them the user has marked as viewed, by path, when there are
    /// more than the pull request itself lists; for those it lists, its
    /// own `viewed` is newer.
    pub viewed: Vec<String>,
    /// The last read failed, and why, for people; the rest is as read
    /// before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireFileDiff {
    pub file: WireChangedFile,
    pub hunks: Vec<WireDiffHunk>,
    /// Why there are no hunks, when lines changed or may have.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missing: Option<WireNoDiff>,
}

/// Why a file's diff is not there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireNoDiff {
    /// It is binary, or empty.
    NoLines,
    /// It is too large; GitHub's page may show it.
    TooLarge,
}

/// A run of changed lines and the lines around them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireDiffHunk {
    /// What git says the lines are in ("fn main() {"); empty when it says
    /// nothing.
    pub context: String,
    pub lines: Vec<WireDiffLine>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireDiffLine {
    pub kind: WireLineKind,
    /// Its number before the change; left out for one added.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old: Option<u32>,
    /// Its number after the change; left out for one deleted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new: Option<u32>,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireLineKind {
    Context,
    Added,
    Deleted,
}

/// A commit of a pull request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WirePullRequestCommit {
    /// The author's login, else the name in the commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_ms: Option<u64>,
    pub oid: String,
    pub short_oid: String,
    pub headline: String,
}

/// A thread a review started on lines of a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireReviewThread {
    /// What replying to it and resolving it name.
    pub id: String,
    pub path: String,
    /// It is about the whole file, so it has no line.
    pub on_file: bool,
    /// The last line it is on, in the file now; left out once that line is
    /// gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    /// The first, when it is on several.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_line: Option<u32>,
    pub side: WireDiffSide,
    pub resolved: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_by: Option<String>,
    pub can_reply: bool,
    /// The user may resolve it, or open it again.
    pub can_resolve: bool,
    /// The lines it was started on, and some before them.
    pub excerpt: Vec<WireDiffLine>,
    /// Oldest first: the first thirty.
    pub comments: Vec<WireThreadComment>,
    /// How many comments were left out.
    pub more_comments: u32,
}

/// A comment in a review thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireThreadComment {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_ms: Option<u64>,
    /// In GitHub's Markdown.
    pub body: String,
    /// It is part of the user's review not yet submitted.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pending: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireReviewer {
    /// A login, or a team's name.
    pub name: String,
    pub verdict: WireVerdict,
}

/// A reviewer's latest verdict, or that one is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireVerdict {
    Requested,
    Approved,
    ChangesRequested,
    Commented,
    Dismissed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireLabel {
    pub name: String,
    /// Its colour: six hex digits, no `#`.
    pub color: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireIssueRef {
    pub number: u64,
    /// Empty while GitHub has not linked it.
    pub title: String,
    pub url: String,
}

/// One check of the head commit: a check run or a commit status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireCheck {
    pub name: String,
    /// The workflow or app it belongs to, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    pub state: WireCheckState,
    /// Where its details are.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireCheckState {
    Passed,
    Failed,
    /// Queued, running or expected.
    Pending,
    Skipped,
    Neutral,
    Cancelled,
}

/// One item of a pull request's timeline. Each carries who and when, if
/// GitHub says (`at_ms` in milliseconds since the Unix epoch).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireActivity {
    Comment {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        author: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at_ms: Option<u64>,
        /// In GitHub's Markdown.
        body: String,
        url: String,
    },
    Review {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        author: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at_ms: Option<u64>,
        verdict: WireVerdict,
        /// In GitHub's Markdown; empty when it says nothing beyond its
        /// verdict.
        body: String,
        /// How many inline comments it has.
        comments: u32,
        /// The threads it started, by their ids.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        threads: Vec<String>,
        url: String,
    },
    Commit(WirePullRequestCommit),
    ReviewRequested {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        actor: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at_ms: Option<u64>,
        /// A login or a team's name.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reviewer: Option<String>,
    },
    ReadyForReview {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        actor: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at_ms: Option<u64>,
    },
    Merged {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        actor: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at_ms: Option<u64>,
        /// The branch it merged into.
        into: String,
    },
    Closed {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        actor: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at_ms: Option<u64>,
    },
    Reopened {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        actor: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at_ms: Option<u64>,
    },
}
