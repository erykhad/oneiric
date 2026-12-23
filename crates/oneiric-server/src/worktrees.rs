//! The daemon's executor: [`DaemonExecutor`] runs [`Effect::CreateWorktree`],
//! [`Effect::RemoveWorktree`], [`Effect::ReadIssue`],
//! [`Effect::RunGitAction`] and the turn snapshots
//! ([`Effect::SnapshotTurn`], [`Effect::DropSnapshots`], ADR 0018) itself,
//! through the user's `git` (`oneiric-git`) and, for an issue a thread
//! starts from, their `gh` (`oneiric-github`), and hands every other
//! effect, a thread's turns, to the Claude provider's executor. A new
//! worktree's setup script runs as part of making it ([`setup`], ADR 0021).
//!
//! A thread's worktree goes in the daemon's worktrees folder (the state
//! directory's `worktrees`), outside every repository, at
//! `<project folder name>/thread-<id>`: thread ids are never used twice,
//! so two projects whose folders share a name never collide (ADR 0014).
//! Nothing outside that folder is ever removed.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use oneiric_core::{Command, Effect, ProjectRoot, StartFrom, ThreadId, WorktreeStart};
use oneiric_engine::{EffectContext, EffectFuture, Executor, NoExecutor};
use oneiric_git::{Git, Listed};
use oneiric_provider_claude::CommitDrafter;
use oneiric_settings::Loaded;
use tokio::sync::{OwnedMutexGuard, watch};

use crate::{
    ClaudeExecutor, DaemonSettings, Repositories, Terminals, git_status, setup, start_from,
};

/// Each thread's lock, while one of its worktree or snapshot effects runs.
type Busy = Arc<Mutex<HashMap<ThreadId, Arc<tokio::sync::Mutex<()>>>>>;

/// Runs the daemon's effects: worktrees here, turns on Claude's executor
/// (or, with none, reported interrupted, as [`NoExecutor`] does).
#[derive(Clone)]
pub struct DaemonExecutor {
    claude: Option<ClaudeExecutor>,
    worktrees: PathBuf,
    /// What drafts a commit's message when the git button gives none.
    drafter: Arc<dyn CommitDrafter>,
    /// The user's `gh`, which reads the issue a worktree starts from.
    gh: Arc<dyn oneiric_github::Gh>,
    /// Closed before a thread's worktree is removed, and what threads'
    /// agents get their variables from.
    terminals: Terminals,
    /// One lock per thread with a worktree effect running, so removing a
    /// thread's worktree waits for making it to end (a thread deleted
    /// while its worktree is made).
    busy: Busy,
    /// What stops a deleted thread's setup script.
    cancels: setup::Cancels,
    /// Say what a default branch falls back to, for a worktree.
    settings: watch::Receiver<Loaded>,
    /// Keeps background fetches out of the repositories effects work in.
    repositories: Repositories,
}

impl DaemonExecutor {
    /// An executor that puts threads' worktrees under `worktrees` (an
    /// absolute path), reading issues they start from through `gh`, runs
    /// turns on `claude`, drafts commit messages with `drafter`, closes
    /// a thread's `terminals` before removing its worktree, and starts
    /// worktrees as `settings` have it for their project.
    pub fn new(
        claude: Option<ClaudeExecutor>,
        worktrees: PathBuf,
        drafter: Arc<dyn CommitDrafter>,
        gh: Arc<dyn oneiric_github::Gh>,
        terminals: Terminals,
        settings: &DaemonSettings,
    ) -> Self {
        // Turns read the issues and pull requests attached to their
        // messages through the same `gh`.
        let claude = claude.map(|claude| claude.reading_github(Arc::clone(&gh)));
        if let Some(claude) = &claude {
            claude.share_variables(terminals.clone());
        }
        Self {
            claude,
            worktrees,
            drafter,
            gh,
            terminals,
            busy: Arc::default(),
            cancels: setup::Cancels::default(),
            settings: settings.changes.clone(),
            repositories: Repositories::default(),
        }
    }

    /// The repositories its effects work in, for the background fetches
    /// that must not run there meanwhile
    /// ([`crate::AutoFetchServices::repositories`]).
    pub fn repositories(&self) -> Repositories {
        self.repositories.clone()
    }

    /// Thread `thread_id`'s lock ([`hold`]).
    fn hold(&self, thread_id: ThreadId) -> impl Future<Output = OwnedMutexGuard<()>> + use<> {
        hold(&self.busy, thread_id)
    }

    /// What threads' turns stream as they run (nothing, with no Claude).
    pub fn streaming(&self) -> crate::StreamingFeed {
        self.claude
            .as_ref()
            .map(ClaudeExecutor::streaming)
            .unwrap_or_default()
    }
}

impl Executor for DaemonExecutor {
    fn run(&self, effect: &Effect, ctx: EffectContext) -> EffectFuture {
        match (effect, &self.claude) {
            (
                Effect::CreateWorktree {
                    thread_id,
                    repo,
                    branch,
                    from,
                    setup_script,
                    start,
                },
                _,
            ) => {
                let making = Making {
                    thread_id: *thread_id,
                    path: worktree_path(&self.worktrees, repo, *thread_id),
                    repo: PathBuf::from(repo.as_str()),
                    branch: branch.clone(),
                    from: from.clone(),
                    gh: Arc::clone(&self.gh),
                    setup_script: setup_script.clone(),
                    start: start.clone(),
                    fallback: git_status::fallback_branch(&self.settings.borrow(), Some(repo)),
                    repositories: self.repositories.clone(),
                };
                let thread_id = *thread_id;
                let held = self.hold(thread_id);
                let busy = Arc::clone(&self.busy);
                // Registered now, in commit order, so a removal that comes
                // after it stops its setup script.
                let cancelled = self.cancels.register(thread_id);
                let cancels = self.cancels.clone();
                Box::pin(async move {
                    let held = held.await;
                    // Its setup script runs while the lock is held, so a
                    // removal waits for it to stop.
                    let command = making.run(Arc::clone(&cancelled), &ctx).await;
                    cancels.forget(thread_id, &cancelled);
                    release(&busy, thread_id, held);
                    command
                })
            }
            (
                Effect::ReadIssue {
                    thread_id,
                    repo,
                    issue,
                },
                _,
            ) => {
                let (thread_id, issue) = (*thread_id, issue.clone());
                let repo = PathBuf::from(repo.as_str());
                let gh = Arc::clone(&self.gh);
                Box::pin(async move {
                    let text = start_from::issue_text(&repo, &issue, gh.as_ref()).await;
                    Some(Command::SeedFirstMessage { thread_id, text })
                })
            }
            (
                Effect::RemoveWorktree {
                    thread_id,
                    repo,
                    path,
                    branch,
                },
                _,
            ) => {
                let removal = Removal {
                    worktrees: self.worktrees.clone(),
                    repo: PathBuf::from(repo.as_str()),
                    recorded: path.as_ref().map(PathBuf::from),
                    path: worktree_path(&self.worktrees, repo, *thread_id),
                    branch: branch.clone(),
                };
                let thread_id = *thread_id;
                // A setup script still running in it stops, so the lock
                // it holds comes free.
                self.cancels.cancel(thread_id);
                let held = self.hold(thread_id);
                let busy = Arc::clone(&self.busy);
                let terminals = self.terminals.clone();
                let repositories = self.repositories.clone();
                Box::pin(async move {
                    let held = held.await;
                    // Windows keeps a folder while a shell is in it.
                    terminals.forget(thread_id).await;
                    let _working = repositories.work_in(&removal.repo).await;
                    let removed = tokio::task::spawn_blocking(move || removal.run()).await;
                    match removed {
                        Ok(Ok(())) => {}
                        Ok(Err(message)) => {
                            tracing::warn!(%thread_id, %message, "could not remove a deleted thread's worktree");
                        }
                        Err(panicked) => {
                            tracing::warn!(%thread_id, %panicked, "removing a deleted thread's worktree failed");
                        }
                    }
                    release(&busy, thread_id, held);
                    None
                })
            }
            (
                Effect::RunGitAction {
                    thread_id,
                    folder,
                    action,
                    message,
                    new_branch,
                },
                _,
            ) => {
                let request = crate::git_actions::GitRequest {
                    thread_id: *thread_id,
                    folder: folder.clone(),
                    action: *action,
                    message: message.clone(),
                    new_branch: new_branch.clone(),
                };
                let drafter = Arc::clone(&self.drafter);
                let repositories = self.repositories.clone();
                Box::pin(async move {
                    Some(crate::git_actions::run(request, drafter, repositories, ctx).await)
                })
            }
            (
                Effect::SnapshotTurn {
                    thread_id,
                    turn,
                    folder,
                    point,
                },
                _,
            ) => {
                let (thread_id, turn, point) = (*thread_id, *turn, *point);
                let dir = match folder {
                    oneiric_core::WorkingFolder::Project(root) => PathBuf::from(root.as_str()),
                    oneiric_core::WorkingFolder::Worktree(path) => PathBuf::from(path),
                    oneiric_core::WorkingFolder::Home => return Box::pin(async { None }),
                };
                // One at a time per thread, in the order asked: a turn's
                // end before the next one's start.
                let held = self.hold(thread_id);
                let busy = Arc::clone(&self.busy);
                Box::pin(async move {
                    let held = held.await;
                    let point_ref = oneiric_git::turn_ref(
                        thread_id.get(),
                        turn,
                        match point {
                            oneiric_core::TurnPoint::Start => oneiric_git::TurnPoint::Start,
                            oneiric_core::TurnPoint::End => oneiric_git::TurnPoint::End,
                        },
                    );
                    let taken = tokio::task::spawn_blocking(move || {
                        Git::find()?.snapshot(&dir, &point_ref)
                    })
                    .await;
                    match taken {
                        Ok(Ok(())) => {}
                        // A folder in no repository has no snapshots.
                        Ok(Err(err)) => {
                            tracing::debug!(%thread_id, turn, %err, "no turn snapshot");
                        }
                        Err(panicked) => {
                            tracing::warn!(%thread_id, turn, %panicked, "a turn snapshot failed");
                        }
                    }
                    release(&busy, thread_id, held);
                    None
                })
            }
            (Effect::DropSnapshots { thread_id, repo }, _) => {
                let thread_id = *thread_id;
                let repo = PathBuf::from(repo.as_str());
                // After any snapshot of the thread still running, so none
                // is written after the drop.
                let held = self.hold(thread_id);
                let busy = Arc::clone(&self.busy);
                Box::pin(async move {
                    let held = held.await;
                    let dropped = tokio::task::spawn_blocking(move || {
                        Git::find()?.drop_snapshots(&repo, thread_id.get())
                    })
                    .await;
                    if let Ok(Err(err)) = dropped {
                        tracing::debug!(%thread_id, %err, "could not drop a deleted thread's snapshots");
                    }
                    release(&busy, thread_id, held);
                    None
                })
            }
            (_, Some(claude)) => claude.run(effect, ctx),
            (_, None) => NoExecutor.run(effect, ctx),
        }
    }
}

/// Thread `thread_id`'s lock: taken now if it is free, so effects started
/// in commit order hold it in that order, else once those before it end.
/// Release it with [`release`] when the effect ends.
fn hold(busy: &Busy, thread_id: ThreadId) -> impl Future<Output = OwnedMutexGuard<()>> + use<> {
    let lock = Arc::clone(
        busy.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(thread_id)
            .or_default(),
    );
    let now = Arc::clone(&lock).try_lock_owned();
    async move {
        match now {
            Ok(guard) => guard,
            Err(_) => lock.lock_owned().await,
        }
    }
}

/// Release thread `thread_id`'s lock `held`, and forget it once nothing
/// else holds or waits for it: an effect still waiting keeps it, so one
/// started later queues behind that one rather than running beside it.
fn release(busy: &Busy, thread_id: ThreadId, held: OwnedMutexGuard<()>) {
    let mut locks = busy.lock().unwrap_or_else(PoisonError::into_inner);
    drop(held);
    if locks
        .get(&thread_id)
        .is_some_and(|lock| Arc::strong_count(lock) == 1)
    {
        locks.remove(&thread_id);
    }
}

/// Where thread `thread_id`'s worktree of `repo` goes under `worktrees`.
fn worktree_path(worktrees: &Path, repo: &ProjectRoot, thread_id: ThreadId) -> PathBuf {
    let project = Path::new(repo.as_str())
        .file_name()
        .map_or_else(|| "project".into(), |name| name.to_string_lossy());
    worktrees
        .join(project.as_ref())
        .join(format!("thread-{}", thread_id.get()))
}

/// Making a thread's worktree and setting it up, step by step, from the
/// step `start` names (ADR 0021): `git worktree add`, reported with
/// [`Command::StartWorktreeCopy`]; copying the files `.worktreeinclude`
/// names; then the setup script, reported with
/// [`Command::StartWorktreeSetup`] (unless `start` is the script: the
/// retry recorded its start), or none, with [`Command::RecordWorktree`].
/// A step that fails ends it with [`Command::FailWorktree`].
struct Making {
    thread_id: ThreadId,
    /// Where this executor makes it.
    path: PathBuf,
    repo: PathBuf,
    branch: String,
    /// What the branch starts from.
    from: StartFrom,
    /// Reads the issue it starts from, when it goes in the first message.
    gh: Arc<dyn oneiric_github::Gh>,
    setup_script: Option<String>,
    start: WorktreeStart,
    /// The default branch where `origin` names none.
    fallback: String,
    /// Background fetches stay out of the repository until the setup
    /// script, which may run for long.
    repositories: Repositories,
}

impl Making {
    /// Run the steps, reporting each start, and return the command that
    /// ends it; `None` if the thread was deleted meanwhile.
    async fn run(self, cancelled: Arc<AtomicBool>, ctx: &EffectContext) -> Option<Command> {
        let thread_id = self.thread_id;
        let fail = |message: String| Some(Command::FailWorktree { thread_id, message });
        let working = match self.start {
            WorktreeStart::Script { .. } => None,
            _ => self.repositories.work_in(&self.repo).await,
        };
        let (path, copy) = match self.start {
            WorktreeStart::Add => {
                let (repo, path, branch) = (self.repo.clone(), self.path.clone(), self.branch);
                let (from, fallback) = (self.from.clone(), self.fallback);
                let made = blocking(move || add(&repo, &path, &branch, &from, &fallback));
                if let Err(message) = made.await {
                    return fail(message);
                }
                let made = Command::StartWorktreeCopy {
                    thread_id,
                    path: self.path.to_string_lossy().into_owned(),
                    seed: start_from::seed(&self.repo, &self.from, self.gh.as_ref()).await,
                };
                if !report(ctx, made).await {
                    return None;
                }
                (self.path, true)
            }
            WorktreeStart::Copy { path } => (PathBuf::from(path), true),
            WorktreeStart::Script { path } => (PathBuf::from(path), false),
        };
        if copy {
            let (repo, at) = (self.repo.clone(), path.clone());
            if let Err(message) = blocking(move || copy_included(&repo, &at)).await {
                return fail(message);
            }
        }
        drop(working);
        // Deleted meanwhile: there is nothing to report to.
        if cancelled.load(Ordering::SeqCst) {
            return None;
        }
        let shown = path.to_string_lossy().into_owned();
        let Some(script) = self.setup_script else {
            return Some(Command::RecordWorktree {
                thread_id,
                path: shown,
            });
        };
        // A retried script's start was recorded with the retry.
        if copy {
            let started = Command::StartWorktreeSetup {
                thread_id,
                path: shown,
                script: script.clone(),
            };
            if !report(ctx, started).await {
                return None;
            }
        }
        setup::run(thread_id, script, path, self.repo, cancelled, ctx).await
    }
}

/// Report `command`, a step's start; `false` if it could not be (the
/// engine stopped), so the effect goes no further.
async fn report(ctx: &EffectContext, command: Command) -> bool {
    match ctx.report(command).await {
        Ok(_) => true,
        Err(err) => {
            tracing::warn!(%err, "could not record a worktree step");
            false
        }
    }
}

/// Run `step` off the async threads, as a failure's message if it fails
/// or panics.
async fn blocking(
    step: impl FnOnce() -> Result<(), String> + Send + 'static,
) -> Result<(), String> {
    tokio::task::spawn_blocking(step)
        .await
        .unwrap_or_else(|panicked| Err(format!("making the worktree failed: {panicked}")))
}

/// Make the worktree, or say why it could not be made, for the thread.
/// What an earlier attempt left (one interrupted, or whose checkout
/// failed) is taken up: a worktree git already made there is kept, one
/// it was cut off making is made again, a folder git does not know (this executor's own, in its worktrees
/// folder) is deleted first, and a branch git made is checked out.
/// `fallback` is [`Git::default_branch`]'s.
fn add(
    repo: &Path,
    path: &Path,
    branch: &str,
    from: &StartFrom,
    fallback: &str,
) -> Result<(), String> {
    let git = Git::find().map_err(|err| err.to_string())?;
    let made = || -> Result<(), oneiric_git::GitError> {
        if path.exists() {
            match git.listed(repo, path)? {
                Listed::Worktree => return Ok(()),
                // Cut off mid-checkout: its files are not all there. Its
                // branch is the thread's, if the thread makes one.
                Listed::Locked => {
                    git.remove_worktree(repo, path)?;
                    if from.makes_branch() {
                        git.delete_branch(repo, branch)?;
                    }
                }
                Listed::No => {
                    std::fs::remove_dir_all(path).map_err(|source| {
                        oneiric_git::GitError::Copy {
                            path: path.to_owned(),
                            source,
                        }
                    })?;
                    git.remove_worktree(repo, path)?;
                }
            }
        }
        start_from::check_out(&git, repo, path, branch, from, fallback)
    };
    made().map_err(|err| {
        tracing::warn!(repo = %repo.display(), %err, "could not make a worktree");
        err.to_string()
    })
}

/// Copy the files `repo`'s `.worktreeinclude` names into the worktree at
/// `path`, or say why they could not be.
fn copy_included(repo: &Path, path: &Path) -> Result<(), String> {
    let git = Git::find().map_err(|err| err.to_string())?;
    git.copy_included(repo, path).map(drop).map_err(|err| {
        tracing::warn!(path = %path.display(), %err, "could not copy files into a worktree");
        err.to_string()
    })
}

/// Removing a deleted thread's worktree and branch.
struct Removal {
    /// The daemon's worktrees folder: nothing outside it is removed.
    worktrees: PathBuf,
    repo: PathBuf,
    /// Where it was recorded ready, if it was.
    recorded: Option<PathBuf>,
    /// Where this executor makes it, for one never recorded.
    path: PathBuf,
    /// The branch to delete; `None` for one the thread checked out.
    branch: Option<String>,
}

/// How often, and how far apart, a removal is tried: on Windows the
/// thread's provider process, stopped by the same delete, may still hold
/// the folder for a moment.
const ATTEMPTS: u32 = 10;
const BETWEEN_ATTEMPTS: Duration = Duration::from_millis(300);

impl Removal {
    /// Remove the worktree, then delete the branch if the thread made it
    /// and the worktree was made (recorded, or its folder is there): a
    /// worktree that failed before git made anything may have failed
    /// because the branch was someone else's. Says what failed, if
    /// anything did.
    fn run(self) -> Result<(), String> {
        let made = self.recorded.is_some() || self.path.exists();
        let path = self.recorded.unwrap_or(self.path);
        if !within(&self.worktrees, &path) {
            return Err(format!(
                "{} is not in the worktrees folder {}; it is left as it is",
                path.display(),
                self.worktrees.display()
            ));
        }
        let git = Git::find().map_err(|err| err.to_string())?;
        let mut failed = Vec::new();
        if let Err(message) = remove_folder(&git, &self.repo, &path) {
            failed.push(message);
        }
        if let Some(branch) = self.branch.filter(|_| made)
            && let Err(err) = git.delete_branch(&self.repo, &branch)
        {
            failed.push(format!("branch {branch}: {err}"));
        }
        if failed.is_empty() {
            Ok(())
        } else {
            Err(failed.join("; "))
        }
    }
}

/// Remove the worktree at `path` through git, trying again for a while if
/// it fails while the folder is there. If git cannot (the repository is
/// gone, or the folder was never registered), the folder, which is the
/// daemon's own, is deleted by hand.
fn remove_folder(git: &Git, repo: &Path, path: &Path) -> Result<(), String> {
    let mut attempt = 1;
    let refused = loop {
        match git.remove_worktree(repo, path) {
            Ok(()) => return Ok(()),
            Err(err) if !path.exists() || attempt == ATTEMPTS => break err,
            Err(_) => {
                attempt += 1;
                std::thread::sleep(BETWEEN_ATTEMPTS);
            }
        }
    };
    if !path.exists() {
        return Err(refused.to_string());
    }
    std::fs::remove_dir_all(path)
        .map_err(|err| format!("{refused}; deleting {} failed too: {err}", path.display()))?;
    // Now that the folder is gone, git can forget it.
    git.remove_worktree(repo, path)
        .map_err(|err| err.to_string())
}

/// Whether `path` is a worktree's place in `worktrees`: absolute, below a
/// project's folder there, with no `..` that could lead out of it.
fn within(worktrees: &Path, path: &Path) -> bool {
    path.is_absolute()
        && path.strip_prefix(worktrees).is_ok_and(|inside| {
            inside.components().count() >= 2
                && inside
                    .components()
                    .all(|part| matches!(part, Component::Normal(_)))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Three effects of one thread, the second waiting when the first ends:
    /// the third waits for the second, never runs beside it, and the lock
    /// is forgotten once all are done.
    #[tokio::test]
    async fn a_threads_effects_hold_its_lock_one_at_a_time() {
        let busy = Busy::default();
        let thread = ThreadId::new(3);
        let first = hold(&busy, thread).await;
        let second = tokio::spawn(hold(&busy, thread));
        tokio::task::yield_now().await;
        release(&busy, thread, first);
        let second = second.await.unwrap();
        let mut third = Box::pin(hold(&busy, thread));
        assert!(
            tokio::time::timeout(Duration::from_millis(50), third.as_mut())
                .await
                .is_err(),
            "the third waits for the second"
        );
        release(&busy, thread, second);
        let third = third.await;
        release(&busy, thread, third);
        assert!(busy.lock().unwrap().is_empty(), "forgotten");
    }

    #[test]
    fn a_worktree_goes_under_its_projects_folder_name_and_thread() {
        let root = ProjectRoot::from_stored(if cfg!(windows) {
            "C:\\work\\app".into()
        } else {
            "/work/app".into()
        });
        assert_eq!(
            worktree_path(Path::new("wt"), &root, ThreadId::new(7)),
            Path::new("wt").join("app").join("thread-7")
        );
    }

    #[test]
    fn only_a_worktrees_place_in_the_folder_is_removed() {
        let folder = std::env::temp_dir().join("oneiric-wt");
        assert!(within(&folder, &folder.join("app").join("thread-2")));
        assert!(!within(&folder, &folder), "the folder itself");
        assert!(!within(&folder, &folder.join("app")), "a project's folder");
        assert!(!within(
            &folder,
            &folder.join("app").join("..").join("..").join("elsewhere")
        ));
        assert!(!within(
            &folder,
            &std::env::temp_dir().join("elsewhere").join("x")
        ));
        assert!(!within(
            Path::new("wt"),
            &Path::new("wt").join("app").join("t")
        ));
    }

    /// What an interrupted attempt left is taken up on retry: a branch git
    /// made, a folder it does not know, a worktree it made.
    #[test]
    fn making_a_worktree_again_takes_up_what_an_earlier_attempt_left() {
        let repo = tempfile::tempdir().unwrap();
        let git = Git::find().unwrap();
        let root = repo.path();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.email", "t@example.com"],
            &["config", "user.name", "T"],
            &["commit", "-q", "--allow-empty", "-m", "first"],
            &["branch", "oneiric/thread-2"],
        ] {
            assert!(
                oneiric_process::Spawn::background(git.program())
                    .current_dir(root)
                    .args(args.iter().copied())
                    .run()
                    .unwrap()
                    .success()
            );
        }
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("app").join("thread-2");
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("half.txt"), "left").unwrap();
        add(
            root,
            &path,
            "oneiric/thread-2",
            &StartFrom::CurrentCommit,
            "main",
        )
        .unwrap();
        assert_eq!(git.listed(root, &path).unwrap(), Listed::Worktree);
        assert!(!path.join("half.txt").exists());
        add(
            root,
            &path,
            "oneiric/thread-2",
            &StartFrom::CurrentCommit,
            "main",
        )
        .unwrap();

        // Cut off mid-checkout, git leaves it locked and in part: it is
        // made again, on an issue's branch too, which was the thread's.
        let issue = StartFrom::Issue {
            number: 418,
            title: "CSV".into(),
            seed: true,
            base: None,
        };
        let path = folder.path().join("app").join("thread-3");
        add(root, &path, "418-csv", &issue, "main").unwrap();
        std::fs::write(path.join("half.txt"), "left").unwrap();
        let lock = ["worktree", "lock", path.to_str().unwrap()];
        assert!(
            oneiric_process::Spawn::background(git.program())
                .current_dir(root)
                .args(lock)
                .run()
                .unwrap()
                .success()
        );
        add(root, &path, "418-csv", &issue, "main").unwrap();
        assert_eq!(git.listed(root, &path).unwrap(), Listed::Worktree);
        assert!(!path.join("half.txt").exists());
    }

    /// A recorded path outside the folder (a log edited by hand, or a
    /// folder moved) is left alone, and so is its branch.
    #[test]
    fn a_removal_outside_the_worktrees_folder_touches_nothing() {
        let folder = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("keep.txt"), "mine").unwrap();
        let removal = Removal {
            worktrees: folder.path().to_owned(),
            repo: outside.path().to_owned(),
            recorded: Some(outside.path().to_owned()),
            path: folder.path().join("app").join("thread-2"),
            branch: Some("main".into()),
        };
        let err = removal.run().unwrap_err();
        assert!(err.contains("not in the worktrees folder"), "{err}");
        assert!(outside.path().join("keep.txt").exists());
    }
}
