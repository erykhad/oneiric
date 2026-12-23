//! GitHub for every connection (ADR 0020): whether the user's `gh` is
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
//! first round, when a client asks, after a query fails (the user may
//! have signed out), and every round while it is missing or not signed in
//! (so signing in in a terminal shows by itself; none of it costs GraphQL
//! points); not every round once signed in, since its sign-in rarely
//! changes. The user's `git` is checked with it (found on `PATH`, its
//! version), for the settings window's Source Control section, and every
//! round while it is missing.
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
use oneiric_git::{Git, GitError, ORIGIN, WorktreeTargets};
use oneiric_github::{Checks, GhCheck, Head, PrState, PullRequest, Repo, Review, SignIn};
use oneiric_protocol::git::WireGitProgram;
use oneiric_protocol::github::{
    WireChecks, WireGhCli, WireGhSignIn, WireGithub, WirePullRequest, WirePullRequestState,
    WireReviewDecision, WireThreadPullRequest,
};
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

/// How often the pull requests are read while someone watches: slowly,
/// since one query a minute costs about 60 of the user's 5,000 points an
/// hour whatever the number of threads, and a refresh is a click away.
pub const PULL_REQUESTS_INTERVAL: Duration = Duration::from_secs(60);

/// What the GitHub monitor runs: the user's `gh` (or a fake), how often,
/// and the wall clock.
#[derive(Clone)]
pub struct GithubServices {
    pub gh: Arc<dyn oneiric_github::Gh>,
    pub interval: Duration,
    /// The wall clock, in milliseconds since the Unix epoch.
    pub now_ms: fn() -> u64,
}

impl GithubServices {
    /// The user's own `gh`, every [`PULL_REQUESTS_INTERVAL`].
    pub fn users_gh() -> Self {
        Self {
            gh: Arc::new(oneiric_github::UsersGh),
            interval: PULL_REQUESTS_INTERVAL,
            now_ms: system_now_ms,
        }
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
    /// The user's `git`; `None` before the first check.
    pub git: Option<GitProgram>,
    /// Each thread's pull request, with the branch it is for, by thread.
    pub pull_requests: BTreeMap<ThreadId, (Head, PullRequest)>,
    pub read_at_ms: Option<u64>,
    /// The last read failed, and why.
    pub problem: Option<String>,
}

/// The user's `git` as a check found it: where it is and its version, or
/// why there is none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum GitProgram {
    Missing(String),
    Found {
        path: PathBuf,
        version: Option<String>,
    },
}

/// Find the user's `git` and ask its version, off the async runtime.
async fn check_git() -> GitProgram {
    let checked = tokio::task::spawn_blocking(|| match Git::find() {
        Err(err) => GitProgram::Missing(err.to_string()),
        Ok(git) => {
            let version = git
                .version()
                .inspect_err(|err| tracing::warn!(%err, "reading git's version failed"))
                .ok();
            GitProgram::Found {
                path: git.program().to_owned(),
                version,
            }
        }
    })
    .await;
    checked.unwrap_or_else(|err| GitProgram::Missing(err.to_string()))
}

/// Follows the daemon's GitHub monitor. Clones follow the same one; it
/// stops once every clone is dropped.
#[derive(Clone)]
pub(crate) struct GithubFeed {
    shared: Arc<Shared>,
    services: GithubServices,
    _task: Arc<AbortOnDrop>,
}

struct Shared {
    latest: watch::Sender<GithubReport>,
    /// Woken when someone starts watching or asks for a round.
    wake: Notify,
    /// A client asked for a round now.
    asked: AtomicBool,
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
        self.shared.wake.notify_one();
        receiver
    }

    /// What the monitor runs, for the Pull requests panel's reads (ADR
    /// 0023), which go through the same `gh` at the same cadence.
    pub(crate) fn services(&self) -> &GithubServices {
        &self.services
    }

    /// Check `gh` and read the pull requests again now (once the round
    /// running, if any, ends), if anyone watches.
    pub(crate) fn refresh(&self) {
        self.shared.asked.store(true, Ordering::SeqCst);
        self.shared.wake.notify_one();
    }
}

/// Start the daemon's GitHub monitor over `engine`'s threads, on the
/// current tokio runtime.
pub(crate) fn monitor(services: GithubServices, engine: EngineHandle) -> GithubFeed {
    let shared = Arc::new(Shared {
        latest: watch::channel(GithubReport::default()).0,
        wake: Notify::new(),
        asked: AtomicBool::new(false),
    });
    let task = tokio::spawn(run(services.clone(), engine, Arc::clone(&shared)));
    GithubFeed {
        shared,
        services,
        _task: Arc::new(AbortOnDrop(task)),
    }
}

async fn run(services: GithubServices, engine: EngineHandle, shared: Arc<Shared>) {
    let latest = &shared.latest;
    let mut last_round: Option<Instant> = None;
    // `gh` is checked on the first round, and again after a failed read.
    let mut check_gh = true;
    loop {
        while latest.receiver_count() == 0 {
            shared.wake.notified().await;
        }
        let asked = shared.asked.swap(false, Ordering::SeqCst);
        if !asked && let Some(last) = last_round {
            tokio::select! {
                () = tokio::time::sleep_until(last + services.interval) => {}
                // Asked for a round, or a new watcher: look again.
                () = shared.wake.notified() => continue,
                // Everyone left before it was due: wait for a watcher.
                () = latest.closed() => continue,
            }
        }
        last_round = Some(Instant::now());
        // Said while a check runs that a client waits for: one it asked
        // for, or the first.
        if asked || latest.borrow().cli.is_none() {
            latest.send_if_modified(|report| !std::mem::replace(&mut report.checking, true));
        }
        let mut report = latest.borrow().clone();
        report.checking = false;
        if asked || check_gh {
            report.cli = Some(oneiric_github::check(services.gh.as_ref()).await);
            report.git = Some(check_git().await);
            report.checked_at_ms = Some((services.now_ms)());
        }
        // Until both are usable, look again next round.
        check_gh = !report.cli.as_ref().is_some_and(GhCheck::signed_in)
            || matches!(report.git, Some(GitProgram::Missing(_)));
        if report.cli.as_ref().is_some_and(GhCheck::signed_in) {
            match read(&services, &engine).await {
                Ok(found) => {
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

/// Every shown thread's pull request: where each folder's branch is
/// pushed, then one query (per [`oneiric_github::MAX_HEADS_PER_QUERY`]
/// branches) for those on GitHub.
async fn read(
    services: &GithubServices,
    engine: &EngineHandle,
) -> Result<BTreeMap<ThreadId, (Head, PullRequest)>, Problem> {
    let folders = engine.project_folders().await?;
    let heads = tokio::task::spawn_blocking(move || heads(&folders))
        .await
        .map_err(|err| Problem::Read(format!("reading the threads' branches failed: {err}")))?;
    let distinct: Vec<Head> = heads
        .values()
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if distinct.is_empty() {
        return Ok(BTreeMap::new());
    }
    let found = oneiric_github::pull_requests(services.gh.as_ref(), &distinct)
        .await
        .map_err(|err| Problem::Read(err.to_string()))?;
    let by_head: BTreeMap<&Head, PullRequest> = distinct
        .iter()
        .zip(found)
        .filter_map(|(head, pull)| Some((head, pull?)))
        .collect();
    Ok(heads
        .into_iter()
        .filter_map(|(thread_id, head)| {
            let pull = by_head.get(&head)?.clone();
            Some((thread_id, (head, pull)))
        })
        .collect())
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
        let Some(dir) = folder_dir(folder) else {
            continue;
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

/// Where a working folder is on disk; `None` for a thread in no project.
pub(crate) fn folder_dir(folder: &WorkingFolder) -> Option<PathBuf> {
    match folder {
        WorkingFolder::Home => None,
        WorkingFolder::Project(root) => Some(PathBuf::from(root.as_str())),
        WorkingFolder::Worktree(path) => Some(PathBuf::from(path)),
    }
}

/// The GitHub branches a thread works on, for its Pull requests panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ThreadBranches {
    pub(crate) repo: Repo,
    /// The one checked out now, if it is pushed to `repo`.
    pub(crate) current: Option<String>,
    /// Newest first, the current one among them.
    pub(crate) branches: Vec<String>,
}

/// The GitHub branches the thread in `folder` works on: in a worktree of
/// its own, every branch it has had checked out there; in its project's
/// folder, whose history every thread shares, the one checked out now.
/// `Ok(None)` when none is on GitHub, or there is no repository; why, when
/// git could not say.
pub(crate) fn thread_branches(
    git: &Git,
    folder: &WorkingFolder,
) -> Result<Option<ThreadBranches>, String> {
    let Some(dir) = folder_dir(folder) else {
        return Ok(None);
    };
    let worked = match folder {
        WorkingFolder::Worktree(_) => git.worktree_push_targets(&dir),
        _ => git.push_target(&dir).map(|target| WorktreeTargets {
            current: target.is_some(),
            targets: target.into_iter().collect(),
        }),
    };
    match worked {
        Ok(worked) => Ok(on_github(&worked)),
        Err(GitError::Failed(message)) if message.contains("not a git repository") => Ok(None),
        Err(err) => Err(err.to_string()),
    }
}

/// The GitHub repository the `origin` of the one at `root` points at;
/// `Ok(None)` when there is none to list: no git, no repository, no
/// `origin`, or one on another host.
pub(crate) fn origin_on_github(root: &std::path::Path) -> Result<Option<Repo>, String> {
    let Ok(git) = Git::find() else {
        return Ok(None);
    };
    if !git.is_repository(root).map_err(|err| err.to_string())? {
        return Ok(None);
    }
    let url = git
        .remote_url(root, ORIGIN)
        .map_err(|err| err.to_string())?;
    Ok(url.and_then(|url| Repo::from_remote_url(&url)))
}

/// The GitHub branches `worked` go to, in one repository.
fn on_github(worked: &WorktreeTargets) -> Option<ThreadBranches> {
    let mut heads = worked.targets.iter().map(|target| {
        Repo::from_remote_url(&target.remote_url)
            .map(|repo| Head::new(repo, target.remote_branch.clone()))
    });
    let first = heads.next()?;
    let current = first.clone().filter(|_| worked.current);
    let heads: Vec<Head> = std::iter::once(first).chain(heads).flatten().collect();
    // One repository a thread: its newest branch's. A branch pushed
    // elsewhere (a fork) is left out.
    let repo = heads.first()?.repo.clone();
    let mut branches: Vec<String> = Vec::new();
    for head in heads {
        if head.repo == repo && !branches.contains(&head.branch) {
            branches.push(head.branch);
        }
    }
    Some(ThreadBranches {
        repo,
        current: current.map(|head| head.branch),
        branches,
    })
}

/// The GitHub branch the branch checked out in `dir` is pushed to, if it
/// is on GitHub.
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
        git: match &report.git {
            None => WireGitProgram::Unchecked,
            Some(GitProgram::Missing(reason)) => WireGitProgram::Missing {
                reason: reason.clone(),
            },
            Some(GitProgram::Found { path, version }) => WireGitProgram::Found {
                path: path.display().to_string(),
                version: version.clone(),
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
        read_at_ms: report.read_at_ms,
        stale: report.problem.is_some() && report.read_at_ms.is_some(),
        problem: report.problem.clone(),
    }
}

pub(crate) fn pr_state(state: PrState) -> WirePullRequestState {
    match state {
        PrState::Open => WirePullRequestState::Open,
        PrState::Draft => WirePullRequestState::Draft,
        PrState::Merged => WirePullRequestState::Merged,
        PrState::Closed => WirePullRequestState::Closed,
    }
}

pub(crate) fn review(review: Review) -> WireReviewDecision {
    match review {
        Review::Approved => WireReviewDecision::Approved,
        Review::ChangesRequested => WireReviewDecision::ChangesRequested,
        Review::ReviewRequired => WireReviewDecision::ReviewRequired,
    }
}

pub(crate) fn checks(checks: Checks) -> WireChecks {
    match checks {
        Checks::Passing => WireChecks::Passing,
        Checks::Failing => WireChecks::Failing,
        Checks::Pending => WireChecks::Pending,
    }
}

fn pull_request(head: &Head, pull: &PullRequest) -> WirePullRequest {
    WirePullRequest {
        number: pull.number,
        title: pull.title.clone(),
        url: pull.url.clone(),
        state: pr_state(pull.state),
        review: pull.review.map(review),
        checks: pull.checks.map(checks),
        base_branch: pull.base_branch.clone(),
        head_branch: head.branch.clone(),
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
            git: Some(GitProgram::Found {
                path: PathBuf::from("git"),
                version: Some("2.47.1".into()),
            }),
            pull_requests: BTreeMap::from([(ThreadId::new(3), (head, pull))]),
            read_at_ms: Some(5),
            problem: Some("timed out".into()),
        };
        let wired = wire(&report);
        assert!(wired.stale, "read once, then failed");
        assert_eq!(
            wired.git,
            WireGitProgram::Found {
                path: "git".into(),
                version: Some("2.47.1".into()),
            }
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
