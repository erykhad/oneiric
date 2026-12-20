//! GitHub for every connection (ADR 0018): whether the user's `gh` is
//! installed and signed in, and the pull request of every thread whose
//! branch has one.
//!
//! One monitor serves the whole daemon, because one GraphQL query covers
//! every thread and all of them share the user's 5,000 points an hour.
//! It runs only while some connection watches (`watch_github`): when the
//! first one does, then every [`PULL_REQUESTS_INTERVAL`], and at once when
//! a client asks (`refresh_pull_requests`, `check_providers`); never twice
//! at once. Each round asks the engine for the working folder of each
//! thread the sidebar shows ([`EngineHandle::project_folders`]), reads
//! where each folder's branch is pushed through `oneiric-git` (off the
//! async runtime), keeps the branches on GitHub, and asks for all of them
//! in one query through `oneiric-github`.
//!
//! `gh` itself is checked (found, its version, `gh auth status`) on the
//! first round, when a client asks, and after a query fails (the user may
//! have signed out); not every round, since its sign-in rarely changes.
//!
//! What it finds is observed, not recorded (ADR 0015): no event, no table,
//! read again after a restart. It is held in a `tokio::sync::watch`
//! channel that each watching connection sends on as it changes.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use oneiric_core::{ThreadId, WorkingFolder};
use oneiric_engine::{EngineError, EngineHandle};
use oneiric_git::Git;
use oneiric_github::{
    Checks, GhCheck, Head, MergeState, PrState, PullRequest, Repo, Review, SignIn,
};
use oneiric_protocol::github::{
    WireChecks, WireGhCli, WireGhSignIn, WireGithub, WireMergeState, WirePullRequest,
    WirePullRequestState, WireReviewDecision, WireThreadPullRequest,
};
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

/// How often the pull requests are read while someone watches: slowly,
/// since one query a minute costs about 60 of the user's 5,000 points an
/// hour whatever the number of threads, and a refresh is a click away.
pub const PULL_REQUESTS_INTERVAL: Duration = Duration::from_secs(60);

/// What the GitHub monitor runs: the user's `gh` (or a fake), how often,
/// the wall clock, and how others ask it for a round now. The git
/// button's executor shares it, to run `gh` and ask for a round once a
/// GitHub action ends (ADR 0019).
#[derive(Clone)]
pub struct GithubServices {
    pub gh: Arc<dyn oneiric_github::Gh>,
    pub interval: Duration,
    /// The wall clock, in milliseconds since the Unix epoch.
    pub now_ms: fn() -> u64,
    pub refresh: GithubRefresh,
}

impl GithubServices {
    /// The user's own `gh`, every [`PULL_REQUESTS_INTERVAL`].
    pub fn users_gh() -> Self {
        Self {
            gh: Arc::new(oneiric_github::UsersGh),
            interval: PULL_REQUESTS_INTERVAL,
            now_ms: system_now_ms,
            refresh: GithubRefresh::default(),
        }
    }
}

/// Asks the GitHub monitor for a round now. Clones ask the same monitor.
#[derive(Clone, Default)]
pub struct GithubRefresh(Arc<Wake>);

#[derive(Default)]
struct Wake {
    /// Woken when someone starts watching or asks for a round.
    notify: Notify,
    /// A round was asked for.
    asked: AtomicBool,
}

impl GithubRefresh {
    /// Check `gh` and read the pull requests again now (once the round
    /// running, if any, ends), if anyone watches.
    pub fn ask(&self) {
        self.0.asked.store(true, Ordering::SeqCst);
        self.0.notify.notify_one();
    }
}

fn system_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|since| u64::try_from(since.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or_default()
}

/// GitHub as the monitor last read it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct GithubReport {
    /// A round a client asked for is running.
    pub checking: bool,
    pub checked_at_ms: Option<u64>,
    /// `None` before the first check.
    pub cli: Option<GhCheck>,
    /// Each thread's pull request, with the branch it is for, by thread.
    pub pull_requests: BTreeMap<ThreadId, (Head, PullRequest)>,
    /// Every thread whose branch goes to GitHub, pull request or not.
    pub on_github: BTreeSet<ThreadId>,
    pub read_at_ms: Option<u64>,
    /// The last read failed, and why.
    pub problem: Option<String>,
}

/// Follows the daemon's GitHub monitor. Clones follow the same one; it
/// stops once every clone is dropped.
#[derive(Clone)]
pub(crate) struct GithubFeed {
    shared: Arc<Shared>,
    _task: Arc<AbortOnDrop>,
}

struct Shared {
    latest: watch::Sender<GithubReport>,
    refresh: GithubRefresh,
}

struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl GithubFeed {
    /// Watch GitHub: the receiver holds the latest report and sees every
    /// change. A round starts at once if none ran in the last interval;
    /// the monitor keeps going for as long as any receiver lives.
    pub(crate) fn watch(&self) -> watch::Receiver<GithubReport> {
        let receiver = self.shared.latest.subscribe();
        self.shared.refresh.0.notify.notify_one();
        receiver
    }

    /// Check `gh` and read the pull requests again now (once the round
    /// running, if any, ends), if anyone watches.
    pub(crate) fn refresh(&self) {
        self.shared.refresh.ask();
    }
}

/// Start the daemon's GitHub monitor over `engine`'s threads, on the
/// current tokio runtime.
pub(crate) fn monitor(services: GithubServices, engine: EngineHandle) -> GithubFeed {
    let shared = Arc::new(Shared {
        latest: watch::channel(GithubReport::default()).0,
        refresh: services.refresh.clone(),
    });
    let task = tokio::spawn(run(services, engine, Arc::clone(&shared)));
    GithubFeed {
        shared,
        _task: Arc::new(AbortOnDrop(task)),
    }
}

async fn run(services: GithubServices, engine: EngineHandle, shared: Arc<Shared>) {
    let latest = &shared.latest;
    let wake = &shared.refresh.0;
    let mut last_round: Option<Instant> = None;
    // `gh` is checked on the first round, and again after a failed read.
    let mut check_gh = true;
    loop {
        while latest.receiver_count() == 0 {
            wake.notify.notified().await;
        }
        let asked = wake.asked.swap(false, Ordering::SeqCst);
        if !asked && let Some(last) = last_round {
            tokio::select! {
                () = tokio::time::sleep_until(last + services.interval) => {}
                // Asked for a round, or a new watcher: look again.
                () = wake.notify.notified() => continue,
                // Everyone left before it was due: wait for a watcher.
                () = latest.closed() => continue,
            }
        }
        last_round = Some(Instant::now());
        if asked {
            latest.send_if_modified(|report| !std::mem::replace(&mut report.checking, true));
        }
        let mut report = latest.borrow().clone();
        report.checking = false;
        if asked || check_gh {
            report.cli = Some(oneiric_github::check(services.gh.as_ref()).await);
            report.checked_at_ms = Some((services.now_ms)());
            check_gh = false;
        }
        if report.cli.as_ref().is_some_and(GhCheck::signed_in) {
            match read(&services, &engine).await {
                Ok((on_github, found)) => {
                    report.on_github = on_github;
                    report.pull_requests = found;
                    report.read_at_ms = Some((services.now_ms)());
                    report.problem = None;
                }
                Err(Problem::EngineStopped) => return,
                Err(Problem::Read(reason)) => {
                    tracing::warn!(%reason, "reading the pull requests failed");
                    report.problem = Some(reason);
                    check_gh = true;
                }
            }
        } else {
            // Nothing can be read: `cli` says why.
            report.pull_requests.clear();
            report.on_github.clear();
            report.problem = None;
        }
        latest.send_if_modified(|current| {
            let changed = *current != report;
            *current = report;
            changed
        });
    }
}

enum Problem {
    EngineStopped,
    Read(String),
}

impl From<EngineError> for Problem {
    fn from(_: EngineError) -> Self {
        Self::EngineStopped
    }
}

/// Every thread whose branch goes to GitHub, and every shown thread's
/// pull request: where each folder's branch is pushed, then one query
/// (per [`oneiric_github::MAX_HEADS_PER_QUERY`] branches) for those on
/// GitHub.
async fn read(
    services: &GithubServices,
    engine: &EngineHandle,
) -> Result<(BTreeSet<ThreadId>, BTreeMap<ThreadId, (Head, PullRequest)>), Problem> {
    let folders = engine.project_folders().await?;
    let heads = tokio::task::spawn_blocking(move || heads(&folders))
        .await
        .map_err(|err| Problem::Read(format!("reading the threads' branches failed: {err}")))?;
    let on_github = heads.keys().copied().collect();
    let distinct: Vec<Head> = heads
        .values()
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if distinct.is_empty() {
        return Ok((on_github, BTreeMap::new()));
    }
    let found = oneiric_github::pull_requests(services.gh.as_ref(), &distinct)
        .await
        .map_err(|err| Problem::Read(err.to_string()))?;
    let by_head: BTreeMap<&Head, PullRequest> = distinct
        .iter()
        .zip(found)
        .filter_map(|(head, pull)| Some((head, pull?)))
        .collect();
    let pulls = heads
        .into_iter()
        .filter_map(|(thread_id, head)| {
            let pull = by_head.get(&head)?.clone();
            Some((thread_id, (head, pull)))
        })
        .collect();
    Ok((on_github, pulls))
}

/// The GitHub branch each thread's folder pushes to, if it has one.
/// Folders threads share are read once; one git cannot read is left out
/// (logged). A folder on its default branch is asked about too: telling
/// it apart would cost a git call a folder a round, while asking costs
/// nothing more (one query, deduplicated by branch), and a pull request
/// from a repository's own default branch (forks' are left out) is rare
/// and real.
fn heads(folders: &[(ThreadId, WorkingFolder)]) -> BTreeMap<ThreadId, Head> {
    let git = match Git::find() {
        Ok(git) => git,
        Err(err) => {
            tracing::debug!(%err, "no git to read the threads' branches with");
            return BTreeMap::new();
        }
    };
    let mut by_folder: BTreeMap<PathBuf, Option<Head>> = BTreeMap::new();
    let mut heads = BTreeMap::new();
    for (thread_id, folder) in folders {
        let dir = match folder {
            WorkingFolder::Home => continue,
            WorkingFolder::Project(root) => PathBuf::from(root.as_str()),
            WorkingFolder::Worktree(path) => PathBuf::from(path),
        };
        let head = by_folder
            .entry(dir)
            .or_insert_with_key(|dir| head_of(&git, dir))
            .clone();
        if let Some(head) = head {
            heads.insert(*thread_id, head);
        }
    }
    heads
}

pub(crate) fn head_of(git: &Git, dir: &std::path::Path) -> Option<Head> {
    let target = match git.push_target(dir) {
        Ok(target) => target?,
        Err(err) => {
            tracing::debug!(%err, dir = %dir.display(), "could not read where a branch is pushed");
            return None;
        }
    };
    let repo = Repo::from_remote_url(&target.remote_url)?;
    Some(Head::new(repo, target.remote_branch))
}

/// The message that sends `report` to a client.
pub(crate) fn message(report: &GithubReport) -> oneiric_protocol::ServerMessage {
    oneiric_protocol::ServerMessage::Github(wire(report))
}

fn wire(report: &GithubReport) -> WireGithub {
    WireGithub {
        checking: report.checking,
        checked_at_ms: report.checked_at_ms,
        cli: match &report.cli {
            None => WireGhCli::Unchecked,
            Some(GhCheck::Missing { reason }) => WireGhCli::Missing {
                reason: reason.clone(),
            },
            Some(GhCheck::Found {
                path,
                version,
                sign_in,
            }) => WireGhCli::Found {
                path: path.display().to_string(),
                version: version.clone(),
                sign_in: match sign_in {
                    SignIn::SignedIn { login } => WireGhSignIn::SignedIn {
                        login: login.clone(),
                    },
                    SignIn::SignedOut => WireGhSignIn::SignedOut,
                    SignIn::Failed(reason) => WireGhSignIn::Failed {
                        reason: reason.clone(),
                    },
                },
            },
        },
        pull_requests: report
            .pull_requests
            .iter()
            .map(|(thread_id, (head, pull))| WireThreadPullRequest {
                thread_id: oneiric_protocol::ThreadId::new(thread_id.get()),
                pull_request: pull_request(head, pull),
            })
            .collect(),
        on_github: report
            .on_github
            .iter()
            .map(|thread_id| oneiric_protocol::ThreadId::new(thread_id.get()))
            .collect(),
        read_at_ms: report.read_at_ms,
        stale: report.problem.is_some() && report.read_at_ms.is_some(),
        problem: report.problem.clone(),
    }
}

fn pull_request(head: &Head, pull: &PullRequest) -> WirePullRequest {
    WirePullRequest {
        number: pull.number,
        title: pull.title.clone(),
        url: pull.url.clone(),
        state: match pull.state {
            PrState::Open => WirePullRequestState::Open,
            PrState::Draft => WirePullRequestState::Draft,
            PrState::Merged => WirePullRequestState::Merged,
            PrState::Closed => WirePullRequestState::Closed,
        },
        review: pull.review.map(|review| match review {
            Review::Approved => WireReviewDecision::Approved,
            Review::ChangesRequested => WireReviewDecision::ChangesRequested,
            Review::ReviewRequired => WireReviewDecision::ReviewRequired,
        }),
        checks: pull.checks.map(|checks| match checks {
            Checks::Passing => WireChecks::Passing,
            Checks::Failing => WireChecks::Failing,
            Checks::Pending => WireChecks::Pending,
        }),
        base_branch: pull.base_branch.clone(),
        head_branch: head.branch.clone(),
        merge_state: pull.merge_state.map(|state| match state {
            MergeState::Clean => WireMergeState::Clean,
            MergeState::Unstable => WireMergeState::Unstable,
            MergeState::Behind => WireMergeState::Behind,
            MergeState::Blocked => WireMergeState::Blocked,
            MergeState::Dirty => WireMergeState::Dirty,
            MergeState::Draft => WireMergeState::Draft,
            MergeState::Unknown => WireMergeState::Unknown,
        }),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn git(dir: &std::path::Path, args: &[&str]) {
        let git = oneiric_process::resolve_program("git").unwrap();
        let ran = oneiric_process::Spawn::background(git)
            .current_dir(dir)
            .args(args.iter().copied())
            .run()
            .unwrap();
        assert!(ran.success(), "{}", String::from_utf8_lossy(&ran.stderr));
    }

    /// A repository with one commit on `main`, `origin` at `remote`, and
    /// `branch` checked out.
    fn repo(remote: &str, branch: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path();
        git(work, &["init", "-q", "-b", "main"]);
        git(work, &["config", "user.email", "test@example.com"]);
        git(work, &["config", "user.name", "Test"]);
        fs::write(work.join("README.md"), "hello").unwrap();
        git(work, &["add", "."]);
        git(work, &["commit", "-q", "-m", "first"]);
        git(work, &["remote", "add", "origin", remote]);
        if branch != "main" {
            git(work, &["switch", "-q", "-c", branch]);
        }
        dir
    }

    fn project(dir: &tempfile::TempDir) -> WorkingFolder {
        WorkingFolder::Project(oneiric_core::ProjectRoot::from_stored(
            dir.path().to_str().unwrap().to_owned(),
        ))
    }

    #[test]
    fn each_threads_folder_gives_the_github_branch_it_pushes_to() {
        let feature = repo("git@github.com:octo/app.git", "eng-412");
        let detached = repo("https://github.com/octo/app", "main");
        git(detached.path(), &["switch", "-q", "--detach"]);
        let elsewhere = repo("https://gitlab.com/octo/app.git", "eng-413");
        let worktree = repo("https://github.com/octo/site.git", "oneiric/thread-5");
        let folders = [
            (ThreadId::new(1), project(&feature)),
            // Sharing the project's folder, and so its branch.
            (ThreadId::new(2), project(&feature)),
            (ThreadId::new(3), project(&detached)),
            (ThreadId::new(4), project(&elsewhere)),
            (
                ThreadId::new(5),
                WorkingFolder::Worktree(worktree.path().to_str().unwrap().to_owned()),
            ),
            (ThreadId::new(6), WorkingFolder::Home),
        ];
        let app = Head::new(Repo::new("octo", "app"), "eng-412");
        assert_eq!(
            heads(&folders),
            BTreeMap::from([
                (ThreadId::new(1), app.clone()),
                (ThreadId::new(2), app),
                (
                    ThreadId::new(5),
                    Head::new(Repo::new("octo", "site"), "oneiric/thread-5")
                ),
            ])
        );
    }

    #[test]
    fn a_report_goes_out_with_each_threads_pull_request() {
        let head = Head::new(Repo::new("octo", "app"), "eng-412");
        let pull = PullRequest {
            number: 131,
            title: "Rate-limit /api/export".into(),
            url: "https://github.com/octo/app/pull/131".into(),
            state: PrState::Open,
            review: Some(Review::Approved),
            checks: Some(Checks::Failing),
            base_branch: "main".into(),
            merge_state: Some(MergeState::Blocked),
        };
        let report = GithubReport {
            checking: false,
            checked_at_ms: Some(5),
            cli: Some(GhCheck::Found {
                path: PathBuf::from("gh"),
                version: Some("2.106.0".into()),
                sign_in: SignIn::SignedIn {
                    login: "octocat".into(),
                },
            }),
            pull_requests: BTreeMap::from([(ThreadId::new(3), (head, pull))]),
            on_github: BTreeSet::from([ThreadId::new(3), ThreadId::new(4)]),
            read_at_ms: Some(5),
            problem: Some("timed out".into()),
        };
        let wired = wire(&report);
        assert!(wired.stale, "read once, then failed");
        assert_eq!(
            wired.on_github,
            [
                oneiric_protocol::ThreadId::new(3),
                oneiric_protocol::ThreadId::new(4)
            ]
        );
        assert_eq!(
            wired.pull_requests,
            [WireThreadPullRequest {
                thread_id: oneiric_protocol::ThreadId::new(3),
                pull_request: WirePullRequest {
                    number: 131,
                    title: "Rate-limit /api/export".into(),
                    url: "https://github.com/octo/app/pull/131".into(),
                    state: WirePullRequestState::Open,
                    review: Some(WireReviewDecision::Approved),
                    checks: Some(WireChecks::Failing),
                    base_branch: "main".into(),
                    head_branch: "eng-412".into(),
                    merge_state: Some(WireMergeState::Blocked),
                },
            }]
        );
        assert!(
            !wire(&GithubReport {
                read_at_ms: None,
                ..report
            })
            .stale,
            "nothing read yet to be stale"
        );
    }
}
