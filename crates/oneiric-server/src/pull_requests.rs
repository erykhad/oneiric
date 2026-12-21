//! The Pull requests panel's reads and actions (ADR 0022): the pull
//! requests of the thread one connection follows, opened from the branches
//! it works on, and the one pull request it has open, read through the
//! user's `gh` for that connection alone; and what a client does to one
//! ([`act`]).
//!
//! A connection follows one thread at a time (`watch_pull_requests`).
//! Its reads run in a task of their own, so the connection's other
//! messages keep flowing: the list (where the thread's branches are
//! pushed, through `oneiric-git`, then one query through
//! `oneiric-github`), then the open pull request (one more query), at
//! once, every [`crate::GithubServices::interval`] after, and at once when
//! the client refreshes or has acted on one. Opening another pull request
//! reads only it. While GitHub works out whether the open one merges, it
//! is read again sooner, a few times. A failed read keeps what was read
//! before, with the reason. After an action, a read begun before it is not
//! sent on: it may show the pull request as it was. Dropping the follower
//! stops its task.
//!
//! Like the threads' pull requests (ADR 0020) these are observed, not
//! recorded: no event, no table.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use oneiric_core::ThreadId;
use oneiric_engine::EngineHandle;
use oneiric_git::Git;
use oneiric_github::{
    Activity, ChangedFile, Check, CheckState, Commit, FileChange, MergeBlock, MergeMethod, Merging,
    PullAction, PullOverview, PullSummary, Repo, ReviewThread, Verdict, WhenReady,
};
use oneiric_protocol::ServerMessage;
use oneiric_protocol::git::{WireChangeKind, WireChangedFile, WireStaging};
use oneiric_protocol::pull_requests::{
    WireActivity, WireCheck, WireCheckState, WireGithubRepository, WireIssueRef, WireLabel,
    WireListedPullRequest, WireMergeBlock, WireMergeMethod, WireMergeWhenReady, WireMerging,
    WirePullRequestAction, WirePullRequestCommit, WirePullRequestList, WirePullRequestOverview,
    WirePullRequestStack, WirePullRequestSummary, WirePullRequestView, WireReviewThread,
    WireReviewer, WireStackedPullRequest, WireVerdict,
};
use tokio::sync::{Notify, mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::github::{
    GithubFeed, GithubServices, ThreadBranches, checks, pr_state, review, thread_branches,
};

/// How many times in a row the open pull request is read again sooner
/// because GitHub had not worked out whether it merges, and how much of
/// the interval each waits: GitHub works it out when asked, in seconds.
const RECHECKS: u32 = 3;
const RECHECK_SHARE: u32 = 12;

/// What a follower read, and which of its rounds of reads began it.
pub(crate) struct Read {
    round: u64,
    pub(crate) message: ServerMessage,
}

/// The pull requests a connection follows, read in a task of their own
/// that ends when this is dropped.
pub(crate) struct Following {
    pub(crate) thread_id: ThreadId,
    number: watch::Sender<Option<u64>>,
    refresh: Arc<Notify>,
    /// How many times what is read was made out of date by an action.
    round: Arc<AtomicU64>,
    task: JoinHandle<()>,
}

impl Drop for Following {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Following {
    /// Follow pull request `number` (or none) of the same thread from now
    /// on: it is read at once; the list is not read again for it.
    pub(crate) fn open(&self, number: Option<u64>) {
        self.number.send_if_modified(|open| {
            let changed = *open != number;
            *open = number;
            changed
        });
    }

    /// Read the list and the open pull request again now.
    pub(crate) fn refresh(&self) {
        self.refresh.notify_one();
    }

    /// The same after an action on a pull request: what is being read now
    /// may not show it, and does not count.
    pub(crate) fn acted(&self) {
        self.round.fetch_add(1, Ordering::SeqCst);
        self.refresh();
    }

    /// Whether `read` is about what is followed now, as it now is: one
    /// read before a change may still arrive after it.
    pub(crate) fn current(&self, read: &Read) -> bool {
        if read.round != self.round.load(Ordering::SeqCst) {
            return false;
        }
        let thread = oneiric_protocol::ThreadId::new(self.thread_id.get());
        match &read.message {
            ServerMessage::PullRequests { thread_id, .. } => *thread_id == thread,
            ServerMessage::PullRequest {
                thread_id, number, ..
            } => *thread_id == thread && Some(*number) == *self.number.borrow(),
            _ => false,
        }
    }
}

/// Start following `thread_id`'s pull requests, and pull request `number`
/// of its branch's repository; what is read goes to `out`.
pub(crate) fn follow(
    feed: GithubFeed,
    engine: EngineHandle,
    thread_id: ThreadId,
    number: Option<u64>,
    out: mpsc::UnboundedSender<Read>,
) -> Following {
    let (number_sender, numbers) = watch::channel(number);
    let refresh = Arc::new(Notify::new());
    let round = Arc::new(AtomicU64::new(0));
    let task = tokio::spawn(run(
        feed,
        engine,
        thread_id,
        numbers,
        Arc::clone(&refresh),
        Arc::clone(&round),
        out,
    ));
    Following {
        thread_id,
        number: number_sender,
        refresh,
        round,
        task,
    }
}

async fn run(
    feed: GithubFeed,
    engine: EngineHandle,
    thread_id: ThreadId,
    mut numbers: watch::Receiver<Option<u64>>,
    refresh: Arc<Notify>,
    rounds: Arc<AtomicU64>,
    out: mpsc::UnboundedSender<Read>,
) {
    let services = feed.services().clone();
    let wire_thread = oneiric_protocol::ThreadId::new(thread_id.get());
    let mut list = WirePullRequestList {
        repository: None,
        pull_requests: Vec::new(),
        read_at_ms: None,
        problem: None,
    };
    let mut branches: Option<ThreadBranches> = None;
    // The pull request last read, and what was read of it.
    let mut view: Option<(u64, WirePullRequestView)> = None;
    let mut read_list = true;
    // When the next round is due: a pull request opened meanwhile does
    // not put it off.
    let mut next = Instant::now();
    let mut rechecks = Rechecks::default();
    loop {
        let round = rounds.load(Ordering::SeqCst);
        if read_list {
            next = Instant::now() + services.interval;
            match branches_of(&engine, thread_id).await {
                Ok(Ok(read)) => {
                    branches = read;
                    read_thread(&services, branches.as_ref(), &mut list).await;
                }
                // What was read stays, and the open pull request is read
                // from the repository it was in.
                Ok(Err(reason)) => list.problem = Some(reason),
                // The engine stopped: so does the daemon.
                Err(()) => return,
            }
            let message = ServerMessage::PullRequests {
                thread_id: wire_thread,
                list: list.clone(),
            };
            if out.send(Read { round, message }).is_err() {
                return;
            }
        }
        let number = *numbers.borrow_and_update();
        if let Some(number) = number {
            let mut shown = match view.take() {
                Some((was, shown)) if was == number => shown,
                _ => {
                    rechecks = Rechecks::default();
                    WirePullRequestView {
                        pull_request: None,
                        read_at_ms: None,
                        problem: None,
                    }
                }
            };
            match &branches {
                None => {
                    shown.pull_request = None;
                    shown.problem = Some(
                        list.problem
                            .clone()
                            .unwrap_or_else(|| NOT_ON_GITHUB.to_owned()),
                    );
                }
                Some(ThreadBranches { repo, .. }) => {
                    match oneiric_github::pull_request_overview(services.gh.as_ref(), repo, number)
                        .await
                    {
                        Ok(Some(pull)) => {
                            shown.pull_request = Some(overview(repo, &pull));
                            shown.problem = None;
                            shown.read_at_ms = Some((services.now_ms)());
                        }
                        Ok(None) => {
                            shown.pull_request = None;
                            shown.problem = Some(format!(
                                "{}/{} has no pull request #{number}.",
                                repo.owner, repo.name
                            ));
                            shown.read_at_ms = Some((services.now_ms)());
                        }
                        Err(err) => {
                            tracing::debug!(%err, number, "reading a pull request failed");
                            shown.problem = Some(err.to_string());
                        }
                    }
                }
            }
            let message = ServerMessage::PullRequest {
                thread_id: wire_thread,
                number,
                view: Box::new(shown.clone()),
            };
            if out.send(Read { round, message }).is_err() {
                return;
            }
            view = Some((number, shown));
        }
        let recheck = rechecks.due(view.as_ref().is_some_and(|(_, view)| is_checking(view)));
        tokio::select! {
            () = tokio::time::sleep_until(next) => read_list = true,
            () = tokio::time::sleep(services.interval / RECHECK_SHARE), if recheck => {
                read_list = false;
            }
            () = refresh.notified() => read_list = true,
            changed = numbers.changed() => {
                if changed.is_err() {
                    return;
                }
                read_list = false;
            }
        }
    }
}

const NOT_ON_GITHUB: &str = "This thread's branch is not on GitHub.";

/// Read the pull requests of `branches` into `list`; a failed read keeps
/// what was there, with the reason.
async fn read_thread(
    services: &GithubServices,
    branches: Option<&ThreadBranches>,
    list: &mut WirePullRequestList,
) {
    let Some(branches) = branches else {
        list.repository = None;
        list.pull_requests.clear();
        list.problem = None;
        list.read_at_ms = Some((services.now_ms)());
        return;
    };
    list.repository = Some(repository(&branches.repo));
    let read = oneiric_github::thread_pull_requests(
        services.gh.as_ref(),
        &branches.repo,
        &branches.branches,
        branches.current.as_deref(),
    )
    .await;
    match read {
        Ok(pulls) => {
            list.pull_requests = pulls
                .iter()
                .map(|pull| WireListedPullRequest {
                    checked_out: branches.current.as_ref() == Some(&pull.head_branch),
                    pull_request: summary(pull),
                })
                .collect();
            list.problem = None;
            list.read_at_ms = Some((services.now_ms)());
        }
        Err(err) => {
            tracing::debug!(%err, "reading a thread's pull requests failed");
            list.problem = Some(err.to_string());
        }
    }
}

/// How often in a row the open pull request was read again because GitHub
/// was still working out whether it merges.
#[derive(Debug, Default)]
struct Rechecks(u32);

impl Rechecks {
    /// Whether to read it again soon, now that GitHub is still working it
    /// out (`checking`) or no longer is.
    fn due(&mut self, checking: bool) -> bool {
        self.0 = if checking { self.0 + 1 } else { 0 };
        checking && self.0 <= RECHECKS
    }
}

/// Whether GitHub was still working out whether the pull request read
/// merges.
fn is_checking(view: &WirePullRequestView) -> bool {
    view.problem.is_none()
        && view
            .pull_request
            .as_ref()
            .and_then(|pull| pull.merging.as_ref())
            .is_some_and(|merging| merging.blocked == Some(WireMergeBlock::Checking))
}

/// The GitHub branches `thread_id` works on, if any are, or why git could
/// not say; `Err` once the engine has stopped.
async fn branches_of(
    engine: &EngineHandle,
    thread_id: ThreadId,
) -> Result<Result<Option<ThreadBranches>, String>, ()> {
    let Some(folder) = engine.working_folder(thread_id).await.map_err(|_| ())? else {
        return Ok(Ok(None));
    };
    // Git blocks until it exits.
    let read = tokio::task::spawn_blocking(move || {
        let git = Git::find().map_err(|err| err.to_string())?;
        thread_branches(&git, &folder)
    });
    Ok(read.await.unwrap_or_else(|err| Err(err.to_string())))
}

fn repository(repo: &Repo) -> WireGithubRepository {
    WireGithubRepository {
        owner: repo.owner.clone(),
        name: repo.name.clone(),
    }
}

/// What a client does to a pull request, and where.
pub(crate) struct Act {
    pub(crate) thread_id: ThreadId,
    pub(crate) repository: WireGithubRepository,
    pub(crate) number: u64,
    pub(crate) action: WirePullRequestAction,
}

/// Do what `act` says, and return the reply to `request_id`. Refused when
/// the thread's branches are not pushed to the repository it names: its
/// folder has moved to another since the client read the pull request,
/// where the number is somebody else's.
pub(crate) async fn act(
    feed: GithubFeed,
    engine: EngineHandle,
    request_id: u64,
    act: Act,
) -> ServerMessage {
    let Act {
        thread_id,
        repository: named,
        number,
        action,
    } = act;
    let rejected = |reason: &str| ServerMessage::Rejected {
        request_id,
        reason: reason.to_owned(),
    };
    if matches!(&action, WirePullRequestAction::Comment { body } if body.trim().is_empty()) {
        return rejected("A comment needs some text.");
    }
    let branches = match branches_of(&engine, thread_id).await {
        Ok(Ok(Some(branches))) => branches,
        Ok(Ok(None)) => return rejected(NOT_ON_GITHUB),
        Ok(Err(reason)) => return ServerMessage::Failed { request_id, reason },
        Err(()) => return rejected("The daemon is stopping."),
    };
    if repository(&branches.repo) != named {
        return rejected(&format!(
            "This thread's branch is no longer in {}/{}.",
            named.owner, named.name
        ));
    }
    let done = oneiric_github::act_on_pull_request(
        feed.services().gh.as_ref(),
        &branches.repo,
        number,
        pull_action(action),
    )
    .await;
    match done {
        Ok(()) => ServerMessage::Accepted {
            request_id,
            created_thread: None,
        },
        Err(reason) => {
            tracing::info!(%thread_id, number, %reason, "acting on a pull request failed");
            ServerMessage::Failed { request_id, reason }
        }
    }
}

fn pull_action(action: WirePullRequestAction) -> PullAction {
    let method = |method| match method {
        WireMergeMethod::Merge => MergeMethod::Merge,
        WireMergeMethod::Squash => MergeMethod::Squash,
        WireMergeMethod::Rebase => MergeMethod::Rebase,
    };
    match action {
        WirePullRequestAction::Comment { body } => PullAction::Comment { body },
        WirePullRequestAction::Close { body } => PullAction::Close { body },
        WirePullRequestAction::Merge {
            method: by,
            head_oid,
        } => PullAction::Merge {
            method: method(by),
            head_oid,
        },
        WirePullRequestAction::MergeWhenReady {
            method: by,
            head_oid,
        } => PullAction::MergeWhenReady {
            method: method(by),
            head_oid,
        },
        WirePullRequestAction::CancelMergeWhenReady => PullAction::CancelMergeWhenReady,
    }
}

fn merging(merging: &Merging) -> WireMerging {
    WireMerging {
        head_oid: merging.head_oid.clone(),
        blocked: merging.blocked.map(|block| match block {
            MergeBlock::NotPermitted => WireMergeBlock::NotPermitted,
            MergeBlock::Draft => WireMergeBlock::Draft,
            MergeBlock::StackedOn { number, mergeable } => {
                WireMergeBlock::StackedOn { number, mergeable }
            }
            MergeBlock::Conflicts => WireMergeBlock::Conflicts,
            MergeBlock::Behind => WireMergeBlock::Behind,
            MergeBlock::Requirements => WireMergeBlock::Requirements,
            MergeBlock::Checking => WireMergeBlock::Checking,
        }),
        methods: merging
            .methods
            .iter()
            .map(|method| match method {
                MergeMethod::Merge => WireMergeMethod::Merge,
                MergeMethod::Squash => WireMergeMethod::Squash,
                MergeMethod::Rebase => WireMergeMethod::Rebase,
            })
            .collect(),
        when_ready: match merging.when_ready {
            WhenReady::On => WireMergeWhenReady::On,
            WhenReady::Off => WireMergeWhenReady::Off,
            WhenReady::NotAllowed => WireMergeWhenReady::NotAllowed,
            WhenReady::Unavailable => WireMergeWhenReady::Unavailable,
        },
    }
}

fn commit(commit: &Commit) -> WirePullRequestCommit {
    WirePullRequestCommit {
        author: commit.author.clone(),
        at_ms: commit.at_ms,
        oid: commit.oid.clone(),
        short_oid: commit.short_oid.clone(),
        headline: commit.headline.clone(),
    }
}

fn file(file: &ChangedFile) -> WireChangedFile {
    let lines = |count: u64| Some(u32::try_from(count).unwrap_or(u32::MAX));
    WireChangedFile {
        path: file.path.clone(),
        from: None,
        kind: match file.change {
            FileChange::Added => WireChangeKind::Added,
            FileChange::Deleted => WireChangeKind::Deleted,
            FileChange::Modified => WireChangeKind::Modified,
            FileChange::Renamed => WireChangeKind::Renamed,
        },
        added: lines(file.additions),
        removed: lines(file.deletions),
        staging: WireStaging::Unstaged,
    }
}

fn thread(thread: ReviewThread) -> WireReviewThread {
    WireReviewThread {
        path: thread.path,
        line: thread.line,
        resolved: thread.resolved,
        author: thread.author,
        body: thread.body,
        replies: thread.replies,
    }
}

fn summary(pull: &PullSummary) -> WirePullRequestSummary {
    WirePullRequestSummary {
        number: pull.number,
        title: pull.title.clone(),
        url: pull.url.clone(),
        state: pr_state(pull.state),
        author: pull.author.clone(),
        created_at_ms: pull.created_at_ms,
        review: pull.review.map(review),
        checks: pull.checks.map(checks),
        failing_checks: pull.failing_checks,
        comments: pull.comments,
        base_branch: pull.base_branch.clone(),
        head_branch: pull.head_branch.clone(),
    }
}

fn verdict(verdict: Verdict) -> WireVerdict {
    match verdict {
        Verdict::Requested => WireVerdict::Requested,
        Verdict::Approved => WireVerdict::Approved,
        Verdict::ChangesRequested => WireVerdict::ChangesRequested,
        Verdict::Commented => WireVerdict::Commented,
        Verdict::Dismissed => WireVerdict::Dismissed,
    }
}

fn check(check: &Check) -> WireCheck {
    WireCheck {
        name: check.name.clone(),
        group: check.group.clone(),
        state: match check.state {
            CheckState::Passed => WireCheckState::Passed,
            CheckState::Failed => WireCheckState::Failed,
            CheckState::Pending => WireCheckState::Pending,
            CheckState::Skipped => WireCheckState::Skipped,
            CheckState::Neutral => WireCheckState::Neutral,
            CheckState::Cancelled => WireCheckState::Cancelled,
        },
        url: check.url.clone(),
    }
}

fn activity(item: &Activity) -> WireActivity {
    match item.clone() {
        Activity::Comment {
            author,
            at_ms,
            body,
            url,
        } => WireActivity::Comment {
            author,
            at_ms,
            body,
            url,
        },
        Activity::Review {
            author,
            at_ms,
            verdict: given,
            body,
            comments,
            threads,
            url,
        } => WireActivity::Review {
            author,
            at_ms,
            verdict: verdict(given),
            body,
            comments,
            threads: threads.into_iter().map(thread).collect(),
            url,
        },
        Activity::Commit(made) => WireActivity::Commit(commit(&made)),
        Activity::ReviewRequested {
            actor,
            at_ms,
            reviewer,
        } => WireActivity::ReviewRequested {
            actor,
            at_ms,
            reviewer,
        },
        Activity::ReadyForReview { actor, at_ms } => WireActivity::ReadyForReview { actor, at_ms },
        Activity::Merged { actor, at_ms, into } => WireActivity::Merged { actor, at_ms, into },
        Activity::Closed { actor, at_ms } => WireActivity::Closed { actor, at_ms },
        Activity::Reopened { actor, at_ms } => WireActivity::Reopened { actor, at_ms },
    }
}

fn overview(repo: &Repo, pull: &PullOverview) -> WirePullRequestOverview {
    WirePullRequestOverview {
        repository: repository(repo),
        number: pull.number,
        title: pull.title.clone(),
        url: pull.url.clone(),
        state: pr_state(pull.state),
        author: pull.author.clone(),
        created_at_ms: pull.created_at_ms,
        additions: pull.additions,
        deletions: pull.deletions,
        changed_files: pull.changed_files,
        commits: pull.commits,
        comments: pull.comments,
        base_branch: pull.base_branch.clone(),
        head_branch: pull.head_branch.clone(),
        stack: pull.stack.as_ref().map(|stack| WirePullRequestStack {
            base: stack.base.clone(),
            pull_requests: stack
                .pulls
                .iter()
                .map(|pull| WireStackedPullRequest {
                    number: pull.number,
                    title: pull.title.clone(),
                })
                .collect(),
        }),
        mergeable: pull.mergeable,
        merging: pull.merging.as_ref().map(merging),
        unresolved_threads: pull.unresolved_threads,
        unresolved_from: pull.unresolved_from.clone(),
        review: pull.review.map(review),
        reviewers: pull
            .reviewers
            .iter()
            .map(|reviewer| WireReviewer {
                name: reviewer.name.clone(),
                verdict: verdict(reviewer.verdict),
            })
            .collect(),
        assignees: pull.assignees.clone(),
        labels: pull
            .labels
            .iter()
            .map(|label| WireLabel {
                name: label.name.clone(),
                color: label.color.clone(),
            })
            .collect(),
        milestone: pull.milestone.clone(),
        closing_issues: pull
            .closing_issues
            .iter()
            .map(|issue| WireIssueRef {
                number: issue.number,
                title: issue.title.clone(),
                url: issue.url.clone(),
            })
            .collect(),
        body: pull.body.clone(),
        checks: pull.checks.map(checks),
        check_runs: pull.check_runs.iter().map(check).collect(),
        commit_log: pull.commit_log.iter().map(commit).collect(),
        files: pull.files.iter().map(file).collect(),
        activity: pull.activity.iter().map(activity).collect(),
        earlier_activity: pull.earlier_activity,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// GitHub gets a few seconds to work a merge out, then the next
    /// minute's read asks; a new push starts the count again.
    #[test]
    fn a_pull_request_being_checked_is_read_again_a_few_times() {
        let mut rechecks = Rechecks::default();
        let due: Vec<bool> = (0..5).map(|_| rechecks.due(true)).collect();
        assert_eq!(due, [true, true, true, false, false]);
        assert!(!rechecks.due(false));
        assert!(rechecks.due(true));
    }
}
