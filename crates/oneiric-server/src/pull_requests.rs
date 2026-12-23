//! The Pull requests panel's reads and actions (ADR 0023): the pull
//! requests of the thread one connection follows, opened from the branches
//! it works on, and the one pull request it has open, read through the
//! user's `gh` for that connection alone; what a client does to one
//! ([`act`]); and what one's details can be set to ([`options`]).
//!
//! A connection follows one thread at a time (`watch_pull_requests`).
//! Its reads run in a task of their own, so the connection's other
//! messages keep flowing: the list (where the thread's branches are
//! pushed, through `oneiric-git`, then one query through
//! `oneiric-github`), then the open pull request (one more query), at
//! once, every [`crate::GithubServices::interval`] after, and at once when
//! the client refreshes or has acted on one. Opening another pull request
//! reads only it. Its diffs are read only for a client that asks for them,
//! and again only when its commits or its base branch's change or the
//! client refreshes. While GitHub works out whether the open one merges, it
//! is read again sooner, a few times. A failed read keeps what was read
//! before, with the reason. After an action, a read begun before it is not
//! sent on: it may show the pull request as it was. Dropping the follower
//! stops its task.
//!
//! Like the threads' pull requests (ADR 0020) these are observed, not
//! recorded: no event, no table.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use oneiric_core::ThreadId;
use oneiric_engine::EngineHandle;
use oneiric_git::Git;
use oneiric_github::{
    Activity, ChangedFile, Check, CheckState, Commit, DetailField, DetailOptions, DiffLine,
    DiffSide, FileChange, FileDiff, LineKind, LineRange, LineSpot, MergeBlock, MergeMethod,
    Merging, NoDiff, PullAction, PullOverview, PullSummary, Repo, ReviewEvent, ReviewThread,
    Verdict, WhenReady,
};
use oneiric_protocol::ServerMessage;
use oneiric_protocol::git::{WireChangeKind, WireChangedFile, WireStaging};
use oneiric_protocol::pull_requests::{
    WireActivity, WireCheck, WireCheckState, WireDetailField, WireDetailOption, WireDetailOptions,
    WireDiffHunk, WireDiffLine, WireDiffSide, WireFileDiff, WireGithubRepository, WireIssueRef,
    WireLabel, WireLineKind, WireLineRange, WireLineSpot, WireListedPullRequest, WireMergeBlock,
    WireMergeMethod, WireMergeWhenReady, WireMerging, WireNoDiff, WirePullRequestAction,
    WirePullRequestChanges, WirePullRequestCommit, WirePullRequestList, WirePullRequestOverview,
    WirePullRequestStack, WirePullRequestSummary, WirePullRequestView, WireReviewEvent,
    WireReviewThread, WireReviewer, WireStackedPullRequest, WireThreadComment, WireVerdict,
};
use tokio::sync::{Notify, mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::github::{
    GithubFeed, GithubServices, ThreadBranches, checks, folder_dir, origin_on_github, pr_state,
    review, thread_branches,
};

/// How many times in a row the open pull request is read again sooner
/// because GitHub had not worked out whether it merges, and how much of
/// the interval each waits: GitHub works it out when asked, in seconds.
const RECHECKS: u32 = 3;
const RECHECK_SHARE: u32 = 12;

/// The pull request a client has open, if any, and whether it wants its
/// diffs too.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Open {
    number: Option<u64>,
    /// It is one of the repository `origin` points at, not of the one the
    /// thread's branches are pushed to.
    of_origin: bool,
    changes: bool,
    /// Counts what it was asked to open: one closed and opened again before
    /// the follower looks is still sent again.
    opening: u64,
}

impl Open {
    pub(crate) fn new(number: Option<u64>, of_origin: bool, changes: bool) -> Self {
        Self {
            number,
            of_origin,
            changes,
            opening: 0,
        }
    }

    /// Whether `other` has the same pull request open.
    fn is_same(&self, other: &Self) -> bool {
        (self.number, self.of_origin) == (other.number, other.of_origin)
    }
}

/// What a follower read, and which of its rounds of reads began it.
pub(crate) struct Read {
    round: u64,
    /// What was open as it was read.
    open: Open,
    pub(crate) message: ServerMessage,
}

/// The pull requests a connection follows, read in a task of their own
/// that ends when this is dropped.
pub(crate) struct Following {
    pub(crate) thread_id: ThreadId,
    open: watch::Sender<Open>,
    refresh: Arc<Notify>,
    /// The client asked for everything again: the diffs too, though the
    /// commits are the same. It stays so until they are read, which they
    /// are only while its Changes tab shows.
    all: Arc<AtomicBool>,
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
    /// Follow `open` of the same thread from now on: it is read at once;
    /// the list is not read again for it.
    pub(crate) fn open(&self, open: Open) {
        self.open.send_if_modified(|now| {
            let opening = now.opening + u64::from(!now.is_same(&open));
            let next = Open { opening, ..open };
            let changed = *now != next;
            *now = next;
            changed
        });
    }

    /// Read the list and the open pull request again now, its diffs too.
    pub(crate) fn refresh(&self) {
        self.all.store(true, Ordering::SeqCst);
        self.refresh.notify_one();
    }

    /// The same after an action on a pull request: what is being read now
    /// may not show it, and does not count.
    pub(crate) fn acted(&self) {
        self.round.fetch_add(1, Ordering::SeqCst);
        self.refresh.notify_one();
    }

    /// Whether `read` is about what is followed now, as it now is: one
    /// read before a change may still arrive after it.
    pub(crate) fn current(&self, read: &Read) -> bool {
        // An action changes no diff, and one dropped would not come again.
        if read.round != self.round.load(Ordering::SeqCst)
            && !matches!(read.message, ServerMessage::PullRequestChanges { .. })
        {
            return false;
        }
        let thread = oneiric_protocol::ThreadId::new(self.thread_id.get());
        match &read.message {
            ServerMessage::PullRequests { thread_id, .. } => *thread_id == thread,
            ServerMessage::PullRequest {
                thread_id, number, ..
            }
            | ServerMessage::PullRequestChanges {
                thread_id, number, ..
            } => {
                let open = self.open.borrow();
                *thread_id == thread && Some(*number) == open.number && read.open.is_same(&open)
            }
            _ => false,
        }
    }
}

/// Start following `thread_id`'s pull requests, and `open` of its
/// branches' repository; what is read goes to `out`.
pub(crate) fn follow(
    feed: GithubFeed,
    engine: EngineHandle,
    thread_id: ThreadId,
    open: Open,
    out: mpsc::UnboundedSender<Read>,
) -> Following {
    let (open_sender, opened) = watch::channel(open);
    let refresh = Arc::new(Notify::new());
    let all = Arc::new(AtomicBool::new(false));
    let round = Arc::new(AtomicU64::new(0));
    let task = tokio::spawn(run(
        feed,
        engine,
        thread_id,
        opened,
        Asked {
            refresh: Arc::clone(&refresh),
            all: Arc::clone(&all),
            round: Arc::clone(&round),
        },
        out,
    ));
    Following {
        thread_id,
        open: open_sender,
        refresh,
        all,
        round,
        task,
    }
}

/// What the connection asks of its follower's task.
struct Asked {
    refresh: Arc<Notify>,
    all: Arc<AtomicBool>,
    round: Arc<AtomicU64>,
}

async fn run(
    feed: GithubFeed,
    engine: EngineHandle,
    thread_id: ThreadId,
    mut opened: watch::Receiver<Open>,
    asked: Asked,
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
    let mut view: Option<Shown> = None;
    let mut read_list = true;
    // Whether to read the open pull request again, though it is the same.
    let mut read_view = true;
    let mut last = Open::default();
    // The diffs last read, and what they were read of.
    let mut diffs: Option<(DiffsOf, WirePullRequestChanges)> = None;
    // When the next round is due: a pull request opened meanwhile does
    // not put it off.
    let mut next = Instant::now();
    let mut rechecks = Rechecks::default();
    loop {
        let round = asked.round.load(Ordering::SeqCst);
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
            let open = last;
            if out
                .send(Read {
                    round,
                    open,
                    message,
                })
                .is_err()
            {
                return;
            }
        }
        let open = *opened.borrow_and_update();
        // Opened again, it is sent again: the client let go of it.
        if let Some(number) = open.number
            && (read_view || open.opening != last.opening)
        {
            let mut now = match view.take() {
                Some(was) if was.number == number && was.of_origin == open.of_origin => was,
                _ => {
                    rechecks = Rechecks::default();
                    Shown {
                        number,
                        of_origin: open.of_origin,
                        repo: None,
                        view: WirePullRequestView {
                            pull_request: None,
                            read_at_ms: None,
                            problem: None,
                        },
                        base_oid: None,
                    }
                }
            };
            // Which repository it is one of, or why that is not known.
            let repo = if open.of_origin {
                match origin_of(&engine, thread_id).await {
                    Ok(Ok(repo)) => repo.ok_or_else(|| ORIGIN_NOT_ON_GITHUB.to_owned()),
                    Ok(Err(reason)) => Err(reason),
                    Err(()) => return,
                }
            } else {
                branches
                    .as_ref()
                    .map(|branches| branches.repo.clone())
                    .ok_or_else(|| {
                        list.problem
                            .clone()
                            .unwrap_or_else(|| NOT_ON_GITHUB.to_owned())
                    })
            };
            now.repo = repo.as_ref().ok().cloned();
            let shown = &mut now.view;
            match &repo {
                Err(reason) => {
                    shown.pull_request = None;
                    shown.problem = Some(reason.clone());
                }
                Ok(repo) => {
                    match oneiric_github::pull_request_overview(services.gh.as_ref(), repo, number)
                        .await
                    {
                        Ok(Some(pull)) => {
                            shown.pull_request = Some(overview(repo, &pull));
                            now.base_oid.clone_from(&pull.base_oid);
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
            if out
                .send(Read {
                    round,
                    open,
                    message,
                })
                .is_err()
            {
                return;
            }
            view = Some(now);
        }
        if open.changes
            && let Some(shown) = &view
            && let Some(repo) = &shown.repo
            && open.number == Some(shown.number)
            && open.of_origin == shown.of_origin
            && let Some(pull) = &shown.view.pull_request
        {
            let all = asked.all.swap(false, Ordering::SeqCst);
            let of = DiffsOf {
                repo: repo.clone(),
                number: shown.number,
                head_oid: pull.merging.head_oid.clone(),
                base: pull.base_branch.clone(),
                base_oid: shown.base_oid.clone(),
            };
            let (changes, fresh) = match diffs.take() {
                Some((was, changes)) if was == of && changes.problem.is_none() && !all => {
                    (changes, false)
                }
                was => {
                    let kept = was
                        .filter(|(was, _)| was.repo == of.repo && was.number == of.number)
                        .map(|(_, changes)| changes);
                    (read_diffs(&services, &of, kept).await, true)
                }
            };
            if fresh || open != last {
                let message = ServerMessage::PullRequestChanges {
                    thread_id: wire_thread,
                    number: shown.number,
                    changes: Box::new(changes.clone()),
                };
                if out
                    .send(Read {
                        round,
                        open,
                        message,
                    })
                    .is_err()
                {
                    return;
                }
            }
            diffs = Some((of, changes));
        }
        last = open;
        let recheck = rechecks.due(view.as_ref().is_some_and(|shown| is_checking(&shown.view)));
        tokio::select! {
            () = tokio::time::sleep_until(next) => (read_list, read_view) = (true, true),
            () = tokio::time::sleep(services.interval / RECHECK_SHARE), if recheck => {
                (read_list, read_view) = (false, true);
            }
            () = asked.refresh.notified() => (read_list, read_view) = (true, true),
            changed = opened.changed() => {
                if changed.is_err() {
                    return;
                }
                (read_list, read_view) = (false, false);
            }
        }
    }
}

/// The pull request a follower last read.
struct Shown {
    number: u64,
    of_origin: bool,
    /// The repository it is one of, once known.
    repo: Option<Repo>,
    view: WirePullRequestView,
    /// Its base branch's newest commit.
    base_oid: Option<String>,
}

/// What a pull request's diffs were read of: they are the same while all
/// of it is. A push to the branch it is based on changes them too.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DiffsOf {
    repo: Repo,
    number: u64,
    head_oid: String,
    base: String,
    base_oid: Option<String>,
}

/// Read the diffs of `of`; a failed read keeps `kept`, those read before,
/// with the reason.
async fn read_diffs(
    services: &GithubServices,
    of: &DiffsOf,
    kept: Option<WirePullRequestChanges>,
) -> WirePullRequestChanges {
    let read =
        oneiric_github::pull_request_changes(services.gh.as_ref(), &of.repo, of.number).await;
    match read {
        Ok(changes) => WirePullRequestChanges {
            head_oid: of.head_oid.clone(),
            files: changes.files.into_iter().map(file_diff).collect(),
            more: changes.more,
            viewed: changes.viewed,
            problem: None,
        },
        Err(err) => {
            tracing::debug!(%err, number = of.number, "reading a pull request's diffs failed");
            WirePullRequestChanges {
                problem: Some(err.to_string()),
                ..kept.unwrap_or(WirePullRequestChanges {
                    head_oid: of.head_oid.clone(),
                    files: Vec::new(),
                    more: false,
                    viewed: Vec::new(),
                    problem: None,
                })
            }
        }
    }
}

const NOT_ON_GITHUB: &str = "This thread's branch is not on GitHub.";
const ORIGIN_NOT_ON_GITHUB: &str = "This project's origin is not on GitHub.";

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
            .is_some_and(|pull| pull.merging.blocked == Some(WireMergeBlock::Checking))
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

/// The GitHub repository the `origin` of `thread_id`'s folder points at,
/// if it is on GitHub, or why git could not say; `Err` once the engine has
/// stopped.
async fn origin_of(
    engine: &EngineHandle,
    thread_id: ThreadId,
) -> Result<Result<Option<Repo>, String>, ()> {
    let folder = engine.working_folder(thread_id).await.map_err(|_| ())?;
    let Some(dir) = folder.as_ref().and_then(folder_dir) else {
        return Ok(Ok(None));
    };
    // Git blocks until it exits.
    let read = tokio::task::spawn_blocking(move || origin_on_github(&dir));
    Ok(read.await.unwrap_or_else(|err| Err(err.to_string())))
}

pub(crate) fn repository(repo: &Repo) -> WireGithubRepository {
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

/// Where a connection's actions reply to, each with whether what the client
/// follows is to be read again for it.
pub(crate) type Done = mpsc::UnboundedSender<(ServerMessage, bool)>;

/// Do what `act` says as `request_id`, and reply to `done`, in a task of
/// its own that is not tied to the connection: a merge GitHub is making is
/// not cut off because the window closed.
pub(crate) fn act_apart(
    feed: GithubFeed,
    engine: EngineHandle,
    request_id: u64,
    what: Act,
    done: Done,
) {
    tokio::spawn(async move {
        let reread = !what.is_mark();
        let reply = always_replying(request_id, act(feed, engine, request_id, what)).await;
        let _ = done.send((reply, reread));
    });
}

/// Do what is sent here one after another, as [`act_apart`] does each:
/// marking a file as viewed and taking the mark back must reach GitHub in
/// that order. What was sent is done after the sender is dropped, too.
pub(crate) fn act_in_order(
    feed: GithubFeed,
    engine: EngineHandle,
    done: Done,
) -> mpsc::UnboundedSender<(u64, Act)> {
    let (sender, mut asked) = mpsc::unbounded_channel::<(u64, Act)>();
    tokio::spawn(async move {
        while let Some((request_id, what)) = asked.recv().await {
            let reread = !what.is_mark();
            let acting = act(feed.clone(), engine.clone(), request_id, what);
            let reply = always_replying(request_id, acting).await;
            let _ = done.send((reply, reread));
        }
    });
    sender
}

/// What `work` replies to `request_id`, or that it failed if it panicked: a
/// client waits for every reply.
pub(crate) async fn always_replying(
    request_id: u64,
    work: impl Future<Output = ServerMessage> + Send + 'static,
) -> ServerMessage {
    tokio::spawn(work).await.unwrap_or_else(|err| {
        tracing::error!(%err, "what was asked of a pull request did not finish");
        ServerMessage::Failed {
            request_id,
            reason: "it did not finish".into(),
        }
    })
}

/// Do what `act` says, and return the reply to `request_id`. Refused when
/// neither the thread's branches nor its `origin` is in the repository it
/// names: its folder has moved to another since the client read the pull request,
/// where the number is somebody else's.
async fn act(feed: GithubFeed, engine: EngineHandle, request_id: u64, act: Act) -> ServerMessage {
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
    let says = match &action {
        WirePullRequestAction::Comment { body }
        | WirePullRequestAction::Reply { body, .. }
        | WirePullRequestAction::CommentOnLines { body, .. }
        | WirePullRequestAction::EditReviewComment { body, .. } => !body.trim().is_empty(),
        _ => true,
    };
    if !says {
        return rejected("A comment needs some text.");
    }
    let repo = match named_repository(&engine, thread_id, &named).await {
        Ok(repo) => repo,
        Err(refused) => return refused.reply(request_id),
    };
    let done = oneiric_github::act_on_pull_request(
        feed.services().gh.as_ref(),
        &repo,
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

/// Why what a client asked of a pull request was not tried.
enum Refused {
    /// It asked for something that cannot be.
    Rejected(String),
    /// It could not be told.
    Failed(String),
}

impl Refused {
    fn reply(self, request_id: u64) -> ServerMessage {
        match self {
            Self::Rejected(reason) => ServerMessage::Rejected { request_id, reason },
            Self::Failed(reason) => ServerMessage::Failed { request_id, reason },
        }
    }
}

/// The repository `thread_id`'s branches are pushed to, or the one its
/// `origin` points at, if it is `named`, the one the client saw.
async fn named_repository(
    engine: &EngineHandle,
    thread_id: ThreadId,
    named: &WireGithubRepository,
) -> Result<Repo, Refused> {
    let branches = branches_of(engine, thread_id).await;
    if let Ok(Ok(Some(branches))) = &branches
        && repository(&branches.repo) == *named
    {
        return Ok(branches.repo.clone());
    }
    if let Ok(Ok(Some(origin))) = origin_of(engine, thread_id).await
        && repository(&origin) == *named
    {
        return Ok(origin);
    }
    match branches {
        Ok(Ok(Some(_))) => Err(Refused::Rejected(format!(
            "This thread's branch is no longer in {}/{}.",
            named.owner, named.name
        ))),
        Ok(Ok(None)) => Err(Refused::Rejected(NOT_ON_GITHUB.to_owned())),
        Ok(Err(reason)) => Err(Refused::Failed(reason)),
        Err(()) => Err(Refused::Rejected("The daemon is stopping.".to_owned())),
    }
}

impl Act {
    /// It marks a file as viewed, or not. Marks are made often, and show at
    /// once in the client that makes them, so nothing is read again for one.
    pub(crate) fn is_mark(&self) -> bool {
        matches!(self.action, WirePullRequestAction::MarkViewed { .. })
    }
}

/// Read what detail `field` of a pull request can be set to, and return
/// the reply to `request_id`.
pub(crate) async fn options(
    feed: GithubFeed,
    engine: EngineHandle,
    request_id: u64,
    thread_id: ThreadId,
    named: WireGithubRepository,
    number: u64,
    field: WireDetailField,
) -> ServerMessage {
    let repo = match named_repository(&engine, thread_id, &named).await {
        Ok(repo) => repo,
        Err(refused) => return refused.reply(request_id),
    };
    let gh = feed.services().gh.clone();
    match oneiric_github::pull_request_options(gh.as_ref(), &repo, number, detail(field)).await {
        Ok(options) => ServerMessage::PullRequestOptions {
            request_id,
            options: detail_options(options),
        },
        Err(err) => ServerMessage::Failed {
            request_id,
            reason: err.to_string(),
        },
    }
}

fn detail(field: WireDetailField) -> DetailField {
    match field {
        WireDetailField::Reviewers => DetailField::Reviewers,
        WireDetailField::Assignees => DetailField::Assignees,
        WireDetailField::Labels => DetailField::Labels,
        WireDetailField::Milestone => DetailField::Milestone,
        WireDetailField::Issues => DetailField::Issues,
    }
}

fn detail_options(options: DetailOptions) -> WireDetailOptions {
    WireDetailOptions {
        options: options
            .options
            .into_iter()
            .map(|option| WireDetailOption {
                id: option.id,
                name: option.name,
                detail: option.detail,
                color: option.color,
                chosen: option.chosen,
            })
            .collect(),
        more: options.more,
    }
}

fn line_range(lines: WireLineRange) -> LineRange {
    let spot = |spot: WireLineSpot| LineSpot {
        side: match spot.side {
            WireDiffSide::Old => DiffSide::Old,
            WireDiffSide::New => DiffSide::New,
        },
        line: spot.line,
    };
    LineRange {
        path: lines.path,
        end: spot(lines.end),
        start: lines.start.map(spot),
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
        WirePullRequestAction::Describe { body, was } => PullAction::Describe { body, was },
        WirePullRequestAction::SetDetails { field, add, remove } => PullAction::SetDetails {
            field: detail(field),
            add,
            remove,
        },
        WirePullRequestAction::Reply { thread, body } => PullAction::Reply { thread, body },
        WirePullRequestAction::Resolve { thread, resolved } => {
            PullAction::Resolve { thread, resolved }
        }
        WirePullRequestAction::CommentOnLines {
            lines,
            body,
            head_oid,
            in_review,
        } => PullAction::CommentOnLines {
            lines: line_range(lines),
            body,
            head_oid,
            in_review,
        },
        WirePullRequestAction::StartReview { head_oid } => PullAction::StartReview { head_oid },
        WirePullRequestAction::SubmitReview {
            event,
            body,
            head_oid,
        } => PullAction::SubmitReview {
            event: match event {
                WireReviewEvent::Approve => ReviewEvent::Approve,
                WireReviewEvent::RequestChanges => ReviewEvent::RequestChanges,
                WireReviewEvent::Comment => ReviewEvent::Comment,
            },
            body,
            head_oid,
        },
        WirePullRequestAction::DiscardReview => PullAction::DiscardReview,
        WirePullRequestAction::EditReviewComment { comment, body } => {
            PullAction::EditReviewComment { comment, body }
        }
        WirePullRequestAction::DeleteReviewComment { comment } => {
            PullAction::DeleteReviewComment { comment }
        }
        WirePullRequestAction::MarkViewed { path, viewed } => {
            PullAction::MarkViewed { path, viewed }
        }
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
            MergeBlock::Merged => WireMergeBlock::Merged,
            MergeBlock::Closed => WireMergeBlock::Closed,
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
        from: file.from.clone(),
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

fn diff_line(line: DiffLine) -> WireDiffLine {
    WireDiffLine {
        kind: match line.kind {
            LineKind::Context => WireLineKind::Context,
            LineKind::Added => WireLineKind::Added,
            LineKind::Deleted => WireLineKind::Deleted,
        },
        old: line.old,
        new: line.new,
        text: line.text,
    }
}

fn file_diff(diff: FileDiff) -> WireFileDiff {
    WireFileDiff {
        file: file(&diff.file),
        hunks: diff
            .hunks
            .into_iter()
            .map(|hunk| WireDiffHunk {
                context: hunk.context,
                lines: hunk.lines.into_iter().map(diff_line).collect(),
            })
            .collect(),
        missing: diff.missing.map(|missing| match missing {
            NoDiff::NoLines => WireNoDiff::NoLines,
            NoDiff::TooLarge => WireNoDiff::TooLarge,
        }),
    }
}

fn thread(thread: &ReviewThread) -> WireReviewThread {
    WireReviewThread {
        id: thread.id.clone(),
        path: thread.path.clone(),
        on_file: thread.on_file,
        line: thread.line,
        start_line: thread.start_line,
        side: match thread.side {
            DiffSide::Old => WireDiffSide::Old,
            DiffSide::New => WireDiffSide::New,
        },
        resolved: thread.resolved,
        resolved_by: thread.resolved_by.clone(),
        can_reply: thread.can_reply,
        can_resolve: thread.can_resolve,
        excerpt: thread.excerpt.iter().cloned().map(diff_line).collect(),
        comments: thread
            .comments
            .iter()
            .map(|comment| WireThreadComment {
                id: comment.id.clone(),
                author: comment.author.clone(),
                at_ms: comment.at_ms,
                body: comment.body.clone(),
                pending: comment.pending,
            })
            .collect(),
        more_comments: thread.more_comments,
    }
}

pub(crate) fn summary(pull: &PullSummary) -> WirePullRequestSummary {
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
            threads,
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
        merging: merging(&pull.merging),
        can_edit: pull.can_edit,
        can_triage: pull.can_triage,
        own: pull.own,
        pending_review: pull.pending_review,
        threads: pull.threads.iter().map(thread).collect(),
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
        closing_waits_for: pull.closing_waits_for.clone(),
        body: pull.body.clone(),
        checks: pull.checks.map(checks),
        check_runs: pull.check_runs.iter().map(check).collect(),
        commit_log: pull.commit_log.iter().map(commit).collect(),
        files: pull.files.iter().map(file).collect(),
        viewed: pull.viewed.clone(),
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

    #[tokio::test]
    async fn work_that_panics_still_replies() {
        let reply = always_replying(7, async { panic!("on purpose") }).await;
        assert!(matches!(reply, ServerMessage::Failed { request_id: 7, .. }));
    }
}
