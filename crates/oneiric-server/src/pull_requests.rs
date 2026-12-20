//! The Pull requests panel's reads (ADR 0022): the pull requests of the
//! thread one connection follows (its branch's own and the stack its open
//! one sits in) and the one pull request it has open, read through the
//! user's `gh` for that connection alone.
//!
//! A connection follows one thread at a time (`watch_pull_requests`).
//! Its reads run in a task of their own, so the connection's other
//! messages keep flowing: the list (where the thread's working folder is
//! pushed, through `oneiric-git`, then one query through
//! `oneiric-github`), then the open pull request (one more query), at
//! once, every [`crate::GithubServices::interval`] after, and at once when
//! the client refreshes. Opening another pull request reads only it. A
//! failed read keeps what was read before, with the reason. Dropping the
//! follower stops its task.
//!
//! Like the threads' pull requests (ADR 0020) these are observed, not
//! recorded: no event, no table.

use std::sync::Arc;

use oneiric_core::ThreadId;
use oneiric_engine::EngineHandle;
use oneiric_git::Git;
use oneiric_github::{
    Activity, BranchPulls, Check, CheckState, Head, PullOverview, PullSummary, Verdict,
};
use oneiric_protocol::ServerMessage;
use oneiric_protocol::pull_requests::{
    WireActivity, WireCheck, WireCheckState, WireGithubBranch, WireIssueRef, WireLabel,
    WirePullRequestList, WirePullRequestOverview, WirePullRequestSummary, WirePullRequestView,
    WireReviewer, WireStackedPullRequest, WireVerdict,
};
use tokio::sync::{Notify, mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::github::{GithubFeed, checks, folder_dir, head_of, pr_state, review};

/// The pull requests a connection follows, read in a task of their own
/// that ends when this is dropped.
pub(crate) struct Following {
    pub(crate) thread_id: ThreadId,
    number: watch::Sender<Option<u64>>,
    refresh: Arc<Notify>,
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

    /// Whether `message` is about what is followed now: one read before a
    /// change may still arrive after it.
    pub(crate) fn current(&self, message: &ServerMessage) -> bool {
        let thread = oneiric_protocol::ThreadId::new(self.thread_id.get());
        match message {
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
    out: mpsc::UnboundedSender<ServerMessage>,
) -> Following {
    let (number_sender, numbers) = watch::channel(number);
    let refresh = Arc::new(Notify::new());
    let task = tokio::spawn(run(
        feed,
        engine,
        thread_id,
        numbers,
        Arc::clone(&refresh),
        out,
    ));
    Following {
        thread_id,
        number: number_sender,
        refresh,
        task,
    }
}

async fn run(
    feed: GithubFeed,
    engine: EngineHandle,
    thread_id: ThreadId,
    mut numbers: watch::Receiver<Option<u64>>,
    refresh: Arc<Notify>,
    out: mpsc::UnboundedSender<ServerMessage>,
) {
    let services = feed.services().clone();
    let wire_thread = oneiric_protocol::ThreadId::new(thread_id.get());
    let mut list = WirePullRequestList {
        branch: None,
        stack: Vec::new(),
        earlier: Vec::new(),
        read_at_ms: None,
        problem: None,
    };
    let mut head: Option<Head> = None;
    // The pull request last read, and what was read of it.
    let mut view: Option<(u64, WirePullRequestView)> = None;
    let mut read_list = true;
    // When the next round is due: a pull request opened meanwhile does
    // not put it off.
    let mut next = Instant::now();
    loop {
        if read_list {
            next = Instant::now() + services.interval;
            head = match branch_of(&engine, thread_id).await {
                Ok(head) => head,
                // The engine stopped: so does the daemon.
                Err(()) => return,
            };
            list.branch = head.as_ref().map(|head| WireGithubBranch {
                owner: head.repo.owner.clone(),
                name: head.repo.name.clone(),
                branch: head.branch.clone(),
            });
            match &head {
                None => {
                    list.stack.clear();
                    list.earlier.clear();
                    list.problem = None;
                    list.read_at_ms = Some((services.now_ms)());
                }
                Some(head) => {
                    match oneiric_github::branch_pull_requests(
                        services.gh.as_ref(),
                        &head.repo,
                        &head.branch,
                    )
                    .await
                    {
                        Ok(pulls) => {
                            wire_list(&mut list, &pulls, head, &feed);
                            list.problem = None;
                            list.read_at_ms = Some((services.now_ms)());
                        }
                        Err(err) => {
                            tracing::debug!(%err, "reading a thread's pull requests failed");
                            list.problem = Some(err.to_string());
                        }
                    }
                }
            }
            let message = ServerMessage::PullRequests {
                thread_id: wire_thread,
                list: list.clone(),
            };
            if out.send(message).is_err() {
                return;
            }
        }
        let number = *numbers.borrow_and_update();
        if let Some(number) = number {
            let mut shown = match view.take() {
                Some((was, shown)) if was == number => shown,
                _ => WirePullRequestView {
                    pull_request: None,
                    read_at_ms: None,
                    problem: None,
                },
            };
            match &head {
                None => {
                    shown.pull_request = None;
                    shown.problem = Some("This thread's branch is not on GitHub.".into());
                }
                Some(head) => {
                    match oneiric_github::pull_request_overview(
                        services.gh.as_ref(),
                        &head.repo,
                        number,
                    )
                    .await
                    {
                        Ok(Some(pull)) => {
                            shown.pull_request = Some(overview(&pull));
                            shown.problem = None;
                            shown.read_at_ms = Some((services.now_ms)());
                        }
                        Ok(None) => {
                            shown.pull_request = None;
                            shown.problem = Some(format!(
                                "{}/{} has no pull request #{number}.",
                                head.repo.owner, head.repo.name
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
            if out.send(message).is_err() {
                return;
            }
            view = Some((number, shown));
        }
        tokio::select! {
            () = tokio::time::sleep_until(next) => read_list = true,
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

/// Where `thread_id`'s working folder is pushed on GitHub, if it is;
/// `Err` once the engine has stopped.
async fn branch_of(engine: &EngineHandle, thread_id: ThreadId) -> Result<Option<Head>, ()> {
    let folder = engine.working_folder(thread_id).await.map_err(|_| ())?;
    let Some(dir) = folder.as_ref().and_then(folder_dir) else {
        return Ok(None);
    };
    // Git blocks until it exits.
    let head = tokio::task::spawn_blocking(move || {
        let git = Git::find().ok()?;
        head_of(&git, &dir)
    })
    .await
    .ok()
    .flatten();
    Ok(head)
}

fn wire_list(list: &mut WirePullRequestList, pulls: &BranchPulls, head: &Head, feed: &GithubFeed) {
    list.stack = pulls
        .stack
        .iter()
        .map(|stacked| WireStackedPullRequest {
            depth: u32::try_from(stacked.depth).unwrap_or(u32::MAX),
            own: stacked.own,
            thread_id: if stacked.own {
                None
            } else {
                feed.thread_on(&Head::new(
                    head.repo.clone(),
                    stacked.pull.head_branch.clone(),
                ))
                .map(|thread_id| oneiric_protocol::ThreadId::new(thread_id.get()))
            },
            pull_request: summary(&stacked.pull),
        })
        .collect();
    list.earlier = pulls.earlier.iter().map(summary).collect();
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
            url,
        } => WireActivity::Review {
            author,
            at_ms,
            verdict: verdict(given),
            body,
            comments,
            url,
        },
        Activity::Commit {
            author,
            at_ms,
            oid,
            short_oid,
            headline,
        } => WireActivity::Commit {
            author,
            at_ms,
            oid,
            short_oid,
            headline,
        },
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

fn overview(pull: &PullOverview) -> WirePullRequestOverview {
    WirePullRequestOverview {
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
        base_branch: pull.base_branch.clone(),
        head_branch: pull.head_branch.clone(),
        mergeable: pull.mergeable,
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
        activity: pull.activity.iter().map(activity).collect(),
        earlier_activity: pull.earlier_activity,
    }
}
