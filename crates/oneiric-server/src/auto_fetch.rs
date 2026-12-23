//! Fetching by itself (`git.autoFetch`, ADR 0031): while a client watches
//! the git status of a thread in a repository, the remotes that status
//! depends on are fetched again and again, as Zed does.
//!
//! One monitor serves the whole daemon, since threads' worktrees share
//! their repository. A connection registers the folder it shows the status
//! of ([`Fetcher::watch`]) and is told when a fetch changed something, to
//! read the status again. A repository is fetched as soon as someone
//! watches it, unless that was done less than the interval ago, then an
//! interval after each fetch ended; one at a time, and never while a git
//! action or a worktree being made or removed has the repository
//! ([`Repositories`]). Nobody asked for these fetches, so they are no git
//! actions: nothing is recorded, and a failure is only logged and waited
//! out for longer each time.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use oneiric_core::ProjectRoot;
use oneiric_git::Git;
use oneiric_settings::Loaded;
use tokio::sync::{Notify, OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock, watch};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::Instant;

/// How long to wait, in seconds, before looking again whether a repository
/// something else had is free.
const BUSY_RETRY: u32 = 5;

/// The longest wait after failures, in seconds, unless the interval itself
/// is longer.
const LONGEST_WAIT: u32 = 15 * 60;

/// Who has which repository: background fetches wait for what the user
/// asked for, and the other way round. Clones share it.
#[derive(Clone, Default)]
pub struct Repositories {
    /// By the folder a repository's worktrees share.
    locks: Arc<Mutex<HashMap<PathBuf, Arc<RwLock<()>>>>>,
}

impl Repositories {
    fn lock(&self, repository: &Path) -> Arc<RwLock<()>> {
        let mut locks = self.locks.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(locks.entry(repository.to_owned()).or_default())
    }

    /// Keep background fetches out of the repository `dir` is in for as
    /// long as the guard lives, once the one running there, if any, has
    /// ended. Others who work in it are not kept out. `None` if `dir` is in
    /// no repository.
    pub(crate) async fn work_in(&self, dir: &Path) -> Option<OwnedRwLockReadGuard<()>> {
        let repository = repository_of(dir.to_owned()).await?;
        Some(self.lock(&repository).read_owned().await)
    }

    /// Have `repository` alone, to fetch; `None` while someone works in it.
    fn fetch_in(&self, repository: &Path) -> Option<OwnedRwLockWriteGuard<()>> {
        self.lock(repository).try_write_owned().ok()
    }
}

/// The folder the worktrees of the repository `dir` is in share, if it is
/// in one.
async fn repository_of(dir: PathBuf) -> Option<PathBuf> {
    let found = tokio::task::spawn_blocking(move || Git::find()?.common_dir(&dir)).await;
    found.ok()?.ok()
}

/// What the background fetches need of the daemon.
#[derive(Clone)]
pub struct AutoFetchServices {
    /// The executor's ([`crate::DaemonExecutor::repositories`]), which
    /// takes repositories for git actions and worktrees.
    pub repositories: Repositories,
    /// How long a second of the interval lasts: a second, but in tests.
    pub second: Duration,
}

impl AutoFetchServices {
    pub fn new(repositories: Repositories) -> Self {
        Self {
            repositories,
            second: Duration::from_secs(1),
        }
    }
}

/// A folder whose status a client watches, and the default branch's
/// fallback there.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Folder {
    dir: PathBuf,
    fallback: String,
}

/// How a fetch of a repository ended.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Outcome {
    /// With whether it moved any ref.
    Fetched { changed: bool },
    /// Someone works in the repository: nothing was done.
    Busy,
    /// Nothing could be fetched, and why.
    Failed(String),
}

/// What fetches: the user's git, or a test's.
trait Fetch: Send + Sync + 'static {
    /// The repository `dir` is in, by the folder its worktrees share.
    fn repository(&self, dir: PathBuf) -> impl Future<Output = Option<PathBuf>> + Send;

    /// Fetch what the status of `folders`, all in `repository`, depends on.
    fn fetch(
        &self,
        repository: PathBuf,
        folders: Vec<Folder>,
    ) -> impl Future<Output = Outcome> + Send;
}

/// The user's git, in repositories nobody works in.
struct UsersGit(Repositories);

impl Fetch for UsersGit {
    fn repository(&self, dir: PathBuf) -> impl Future<Output = Option<PathBuf>> + Send {
        repository_of(dir)
    }

    async fn fetch(&self, repository: PathBuf, folders: Vec<Folder>) -> Outcome {
        let Some(held) = self.0.fetch_in(&repository) else {
            return Outcome::Busy;
        };
        let fetched = tokio::task::spawn_blocking(move || {
            // Kept until git is done, whatever becomes of who waits here.
            let _held = held;
            fetch(&folders)
        });
        let fetched = fetched.await;
        fetched.unwrap_or_else(|err| Outcome::Failed(format!("git did not finish: {err}")))
    }
}

/// Fetch the remotes `folders`, all in one repository, depend on, each
/// once. Blocks.
fn fetch(folders: &[Folder]) -> Outcome {
    let git = match Git::find() {
        Ok(git) => git,
        Err(err) => return Outcome::Failed(err.to_string()),
    };
    let mut remotes: Vec<String> = Vec::new();
    for folder in folders {
        match git.remotes_to_follow(&folder.dir, &folder.fallback) {
            Ok(found) => {
                for remote in found {
                    if !remotes.contains(&remote) {
                        remotes.push(remote);
                    }
                }
            }
            Err(err) => return Outcome::Failed(err.to_string()),
        }
    }
    let Some(folder) = folders.first().filter(|_| !remotes.is_empty()) else {
        return Outcome::Fetched { changed: false };
    };
    match git.fetch_in_background(&folder.dir, &remotes) {
        Err(err) => Outcome::Failed(err.to_string()),
        Ok(fetched) => {
            let failed: Vec<String> = fetched
                .failed
                .iter()
                .map(|(remote, err)| format!("{remote}: {err}"))
                .collect();
            // One that fails must not slow the others down.
            if failed.len() == remotes.len() {
                return Outcome::Failed(failed.join("; "));
            }
            for failure in failed {
                tracing::debug!(folder = %folder.dir.display(), %failure, "a remote could not be fetched by itself");
            }
            Outcome::Fetched {
                changed: fetched.changed,
            }
        }
    }
}

/// The daemon's background fetches. Clones share them; they stop once every
/// clone is dropped.
#[derive(Clone)]
pub(crate) struct Fetcher {
    shared: Arc<Shared>,
    _task: Arc<AbortOnDrop>,
}

#[derive(Default)]
struct Shared {
    watched: Mutex<Watched>,
    /// Woken when someone starts or stops watching.
    wake: Notify,
}

impl Shared {
    fn watched(&self) -> std::sync::MutexGuard<'_, Watched> {
        self.watched.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Default)]
struct Watched {
    by_id: BTreeMap<u64, Watcher>,
    next_id: u64,
    /// How many fetches changed something so far.
    changes: u64,
}

#[derive(Clone)]
struct Watcher {
    dir: PathBuf,
    /// The project whose settings say whether to fetch.
    project: Option<ProjectRoot>,
    changed: Arc<Notify>,
}

struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// A client watches the git status of a folder, until this is dropped.
pub(crate) struct Watching {
    shared: Arc<Shared>,
    id: u64,
    dir: PathBuf,
    changed: Arc<Notify>,
}

impl Watching {
    pub(crate) fn is_of(&self, dir: &Path) -> bool {
        self.dir == dir
    }
}

impl Drop for Watching {
    fn drop(&mut self) {
        self.shared.watched().by_id.remove(&self.id);
        self.shared.wake.notify_one();
    }
}

/// Completes when a fetch changed something in the repository watched
/// (never, while none is).
pub(crate) async fn changed(watching: Option<&Watching>) {
    match watching {
        Some(watching) => watching.changed.notified().await,
        None => std::future::pending().await,
    }
}

impl Fetcher {
    /// How many fetches changed something so far: taken before a status is
    /// read, it tells [`Self::watch`] whether that status may be stale.
    pub(crate) fn changes(&self) -> u64 {
        self.shared.watched().changes
    }

    /// Have the repository of `dir`, whose status a client watches, fetched
    /// as the settings of `project` say. The status was read after `seen`
    /// changes ([`Self::changes`]).
    pub(crate) fn watch(&self, dir: PathBuf, project: Option<ProjectRoot>, seen: u64) -> Watching {
        let changed = Arc::new(Notify::new());
        let id = {
            let mut watched = self.shared.watched();
            let id = watched.next_id;
            watched.next_id += 1;
            let watcher = Watcher {
                dir: dir.clone(),
                project,
                changed: Arc::clone(&changed),
            };
            watched.by_id.insert(id, watcher);
            if watched.changes != seen {
                changed.notify_one();
            }
            id
        };
        self.shared.wake.notify_one();
        Watching {
            shared: Arc::clone(&self.shared),
            id,
            dir,
            changed,
        }
    }
}

/// Start the daemon's background fetches, as `settings` have them from
/// moment to moment, on the current tokio runtime.
pub(crate) fn start(services: AutoFetchServices, settings: watch::Receiver<Loaded>) -> Fetcher {
    let git = UsersGit(services.repositories);
    start_with(git, settings, services.second)
}

fn start_with(git: impl Fetch, settings: watch::Receiver<Loaded>, second: Duration) -> Fetcher {
    let shared = Arc::new(Shared::default());
    let monitor = Monitor {
        git: Arc::new(git),
        second,
        shared: Arc::clone(&shared),
        repository_of: HashMap::new(),
        repositories: HashMap::new(),
        fetches: JoinSet::new(),
    };
    Fetcher {
        shared,
        _task: Arc::new(AbortOnDrop(tokio::spawn(monitor.run(settings)))),
    }
}

struct Monitor<G> {
    git: Arc<G>,
    second: Duration,
    shared: Arc<Shared>,
    /// The repository of each folder watched, if it is in one.
    repository_of: HashMap<PathBuf, Option<PathBuf>>,
    /// How each repository's fetches went, kept while nobody watches: one
    /// just fetched is not fetched again for being opened.
    repositories: HashMap<PathBuf, Repository>,
    fetches: JoinSet<Outcome>,
}

#[derive(Default)]
struct Repository {
    /// The fetch that runs.
    running: Option<tokio::task::Id>,
    /// When the last one ended.
    ended: Option<Instant>,
    /// How many failed since the last that did not.
    failures: u32,
    /// Someone worked in it: not before then.
    busy_until: Option<Instant>,
}

impl Repository {
    /// When it is to be fetched next; `None`: now.
    fn due(&self, every: Duration, second: Duration) -> Option<Instant> {
        let after_last = self
            .ended
            .map(|ended| ended + wait(every, self.failures, second));
        after_last.max(self.busy_until)
    }
}

/// How long to wait after a fetch, the last `failures` having failed: the
/// interval `every`, twice as long for each failure.
fn wait(every: Duration, failures: u32, second: Duration) -> Duration {
    let longest = every.max(second * LONGEST_WAIT);
    every
        .saturating_mul(2_u32.saturating_pow(failures))
        .min(longest)
}

/// What is wanted of a repository.
struct Wanted {
    every: Duration,
    folders: Vec<Folder>,
}

impl<G: Fetch> Monitor<G> {
    /// Fetch what is due, then wait for the next to be, for one to end, or
    /// for what is watched or the settings to change; until the settings
    /// are no longer followed.
    async fn run(mut self, mut settings: watch::Receiver<Loaded>) {
        let shared = Arc::clone(&self.shared);
        loop {
            self.find_repositories().await;
            let wanted = self.wanted(&settings.borrow_and_update());
            let next = self.fetch_due(wanted);
            let due = async {
                match next {
                    Some(next) => tokio::time::sleep_until(next).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                () = shared.wake.notified() => {}
                () = due => {}
                changed = settings.changed() => {
                    if changed.is_err() {
                        return;
                    }
                }
                Some(done) = self.fetches.join_next_with_id() => match done {
                    Ok((id, outcome)) => self.ended(id, outcome),
                    Err(err) => {
                        let why = format!("the fetch did not finish: {err}");
                        self.ended(err.id(), Outcome::Failed(why));
                    }
                },
            }
        }
    }

    /// Find the repository of each folder now watched.
    async fn find_repositories(&mut self) {
        let dirs: Vec<PathBuf> = {
            let watched = self.shared.watched();
            watched.by_id.values().map(|w| w.dir.clone()).collect()
        };
        self.repository_of.retain(|dir, _| dirs.contains(dir));
        for dir in dirs {
            if !self.repository_of.contains_key(&dir) {
                let repository = self.git.repository(dir.clone()).await;
                self.repository_of.insert(dir, repository);
            }
        }
    }

    /// The repository `watcher` watches a folder of.
    fn repository_of(&self, watcher: &Watcher) -> Option<&PathBuf> {
        self.repository_of.get(&watcher.dir)?.as_ref()
    }

    /// The repositories to fetch, as `settings` have it for the projects
    /// of the threads watched there: as often as the one that asks for the
    /// shortest interval.
    fn wanted(&self, settings: &Loaded) -> BTreeMap<PathBuf, Wanted> {
        let mut wanted: BTreeMap<PathBuf, Wanted> = BTreeMap::new();
        for watcher in self.shared.watched().by_id.values() {
            let project = watcher.project.as_ref().map(ProjectRoot::as_str);
            let git = &settings.settings_for(project).git;
            let Some(repository) = self.repository_of(watcher).filter(|_| git.auto_fetch) else {
                continue;
            };
            let every = self.second * git.auto_fetch_interval;
            let folder = Folder {
                dir: watcher.dir.clone(),
                fallback: git.fallback_branch_name.clone(),
            };
            let wanted = wanted.entry(repository.clone()).or_insert(Wanted {
                every,
                folders: Vec::new(),
            });
            wanted.every = wanted.every.min(every);
            if !wanted.folders.contains(&folder) {
                wanted.folders.push(folder);
            }
        }
        wanted
    }

    /// Start fetching each repository in `wanted` that is due and not being
    /// fetched, and return when the next one is.
    fn fetch_due(&mut self, wanted: BTreeMap<PathBuf, Wanted>) -> Option<Instant> {
        for (path, repository) in &mut self.repositories {
            // Turned off, or left, and on again, it starts afresh.
            if !wanted.contains_key(path) {
                repository.failures = 0;
            }
        }
        let now = Instant::now();
        let mut next: Option<Instant> = None;
        for (path, wanted) in wanted {
            let repository = self.repositories.entry(path.clone()).or_default();
            if repository.running.is_some() {
                continue;
            }
            match repository.due(wanted.every, self.second) {
                Some(due) if due > now => next = Some(next.map_or(due, |next| next.min(due))),
                _ => {
                    let git = Arc::clone(&self.git);
                    let fetch = self
                        .fetches
                        .spawn(async move { git.fetch(path, wanted.folders).await });
                    repository.running = Some(fetch.id());
                }
            }
        }
        next
    }

    /// Fetch `id` ended so: remember it, and tell who watches its
    /// repository if it changed something.
    fn ended(&mut self, id: tokio::task::Id, outcome: Outcome) {
        let mut repositories = self.repositories.iter_mut();
        let Some((path, repository)) = repositories.find(|(_, r)| r.running == Some(id)) else {
            return;
        };
        repository.running = None;
        repository.busy_until = None;
        let now = Instant::now();
        match outcome {
            Outcome::Busy => repository.busy_until = Some(now + self.second * BUSY_RETRY),
            Outcome::Failed(reason) => {
                repository.ended = Some(now);
                repository.failures = repository.failures.saturating_add(1);
                tracing::info!(
                    repository = %path.display(),
                    failures = repository.failures,
                    %reason,
                    "a background fetch failed"
                );
            }
            Outcome::Fetched { changed } => {
                repository.ended = Some(now);
                repository.failures = 0;
                if !changed {
                    return;
                }
                let path = path.clone();
                let mut watched = self.shared.watched();
                watched.changes += 1;
                for watcher in watched.by_id.values() {
                    // One not looked up yet may be in it.
                    let found = self.repository_of.get(&watcher.dir);
                    if found.is_none_or(|found| found.as_ref() == Some(&path)) {
                        watcher.changed.notify_one();
                    }
                }
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use std::sync::MutexGuard;

    use super::*;

    const ON: &str = r#"{ "git": { "autoFetch": true } }"#;
    const MINUTE: Duration = Duration::from_secs(60);

    /// A git whose repositories are the first folder of a path
    /// (`app/a` and `app/b` are worktrees of `app`), and whose fetches take
    /// a second and end as told, else having changed nothing.
    #[derive(Clone, Default)]
    struct FakeGit(Arc<Mutex<Told>>);

    #[derive(Default)]
    struct Told {
        outcomes: Vec<Outcome>,
        /// Each fetch: when it began, and of what.
        fetched: Vec<(Instant, PathBuf, Vec<Folder>)>,
        running: usize,
    }

    impl FakeGit {
        fn told(&self) -> MutexGuard<'_, Told> {
            self.0.lock().unwrap()
        }

        /// How long after `start` each fetch began, in seconds.
        fn seconds_after(&self, start: Instant) -> Vec<u64> {
            let told = self.told();
            let began = told.fetched.iter().map(|(began, ..)| *began - start);
            began.map(|after| after.as_secs()).collect()
        }
    }

    impl Fetch for FakeGit {
        async fn repository(&self, dir: PathBuf) -> Option<PathBuf> {
            dir.iter().next().map(PathBuf::from)
        }

        async fn fetch(&self, repository: PathBuf, folders: Vec<Folder>) -> Outcome {
            let outcome = {
                let mut told = self.told();
                assert_eq!(told.running, 0, "one at a time");
                told.running += 1;
                told.fetched.push((Instant::now(), repository, folders));
                match told.outcomes.is_empty() {
                    true => Outcome::Fetched { changed: false },
                    false => told.outcomes.remove(0),
                }
            };
            tokio::time::sleep(Duration::from_secs(1)).await;
            self.told().running -= 1;
            outcome
        }
    }

    struct Daemon {
        git: FakeGit,
        settings: watch::Sender<Loaded>,
        fetcher: Fetcher,
        start: Instant,
    }

    impl Daemon {
        fn new(settings: &str) -> Self {
            let git = FakeGit::default();
            let (settings, changes) = watch::channel(oneiric_settings::parse(settings));
            Self {
                fetcher: start_with(git.clone(), changes, Duration::from_secs(1)),
                git,
                settings,
                start: Instant::now(),
            }
        }

        fn set(&self, settings: &str) {
            let _ = self.settings.send(oneiric_settings::parse(settings));
        }

        fn watch(&self, dir: &str) -> Watching {
            self.fetcher.watch(dir.into(), None, self.fetcher.changes())
        }

        fn fetches(&self) -> Vec<u64> {
            self.git.seconds_after(self.start)
        }
    }

    /// Whether `watching` is told of a change now.
    async fn is_told(watching: &Watching) -> bool {
        tokio::time::timeout(Duration::from_millis(1), changed(Some(watching)))
            .await
            .is_ok()
    }

    /// At once, then the interval after each ended, for as long as someone
    /// watches; one who comes back sooner finds it fetched.
    #[tokio::test(start_paused = true)]
    async fn a_repository_is_fetched_while_it_is_watched() {
        let daemon = Daemon::new(ON);
        tokio::time::sleep(MINUTE).await;
        assert!(daemon.fetches().is_empty(), "nobody watches");
        let watching = daemon.watch("app/a");
        tokio::time::sleep(MINUTE * 2).await;
        assert_eq!(daemon.fetches(), [60, 121]);
        drop(watching);
        tokio::time::sleep(MINUTE * 3).await;
        assert_eq!(daemon.fetches(), [60, 121], "nobody watches any more");
        let _watching = daemon.watch("app/a");
        tokio::time::sleep(Duration::from_secs(10)).await;
        assert_eq!(daemon.fetches(), [60, 121, 360]);
        drop(_watching);
        let _watching = daemon.watch("app/a");
        tokio::time::sleep(Duration::from_secs(40)).await;
        assert_eq!(daemon.fetches(), [60, 121, 360], "fetched just now");
        tokio::time::sleep(Duration::from_secs(20)).await;
        assert_eq!(daemon.fetches(), [60, 121, 360, 421]);
    }

    /// Off unless turned on, and a change of the settings applies at once.
    #[tokio::test(start_paused = true)]
    async fn the_settings_say_whether_and_how_often() {
        let daemon = Daemon::new("{}");
        let _watching = daemon.watch("app/a");
        tokio::time::sleep(MINUTE * 2).await;
        assert!(daemon.fetches().is_empty(), "off by default");
        daemon.set(ON);
        tokio::time::sleep(Duration::from_secs(10)).await;
        assert_eq!(daemon.fetches(), [120]);
        daemon.set(r#"{ "git": { "autoFetch": true, "autoFetchInterval": 20 } }"#);
        tokio::time::sleep(Duration::from_secs(20)).await;
        assert_eq!(daemon.fetches(), [120, 141]);
        daemon.set("{}");
        tokio::time::sleep(MINUTE * 5).await;
        assert_eq!(daemon.fetches(), [120, 141]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_project_can_have_it_otherwise() {
        let daemon = Daemon::new(
            r#"{
                "git": { "autoFetch": true },
                "projects": {
                    "/off": { "git": { "autoFetch": false } },
                    "/often": {
                        "git": { "autoFetchInterval": 30, "fallbackBranchName": "develop" },
                    },
                },
            }"#,
        );
        let watch = |dir: &str, project: &str| {
            let project = ProjectRoot::from_stored(project.into());
            daemon.fetcher.watch(dir.into(), Some(project), 0)
        };
        let _off = watch("off", "/off");
        tokio::time::sleep(MINUTE).await;
        assert!(daemon.fetches().is_empty());
        let _often = watch("often", "/often");
        tokio::time::sleep(Duration::from_secs(40)).await;
        assert_eq!(daemon.fetches(), [60, 91]);
        let told = daemon.git.told();
        let folder = Folder {
            dir: "often".into(),
            fallback: "develop".into(),
        };
        assert_eq!(told.fetched[0].2, [folder]);
    }

    /// Threads' worktrees share their repository: one fetch does for all,
    /// and everyone who watches it is told.
    #[tokio::test(start_paused = true)]
    async fn a_repository_is_fetched_once_for_all_its_worktrees() {
        let daemon = Daemon::new(ON);
        let changed = Outcome::Fetched { changed: true };
        daemon.git.told().outcomes = vec![Outcome::Fetched { changed: false }, changed];
        let (a, b) = (daemon.watch("app/a"), daemon.watch("app/b"));
        let other = daemon.watch("app/a");
        tokio::time::sleep(Duration::from_secs(10)).await;
        assert_eq!(daemon.fetches(), [0]);
        {
            let told = daemon.git.told();
            let (_, repository, folders) = &told.fetched[0];
            assert_eq!(repository, Path::new("app"));
            let dirs: Vec<&Path> = folders.iter().map(|f| f.dir.as_path()).collect();
            assert_eq!(dirs, [Path::new("app/a"), Path::new("app/b")]);
        }
        assert!(!is_told(&a).await, "it changed nothing");
        tokio::time::sleep(MINUTE).await;
        assert_eq!(daemon.fetches(), [0, 61]);
        for watching in [&a, &b, &other] {
            assert!(is_told(watching).await);
            assert!(!is_told(watching).await, "once");
        }
    }

    /// A status read before a fetch changed something may show what was:
    /// whoever starts to watch with it is told at once.
    #[tokio::test(start_paused = true)]
    async fn a_status_read_before_a_change_is_stale() {
        let daemon = Daemon::new(ON);
        daemon.git.told().outcomes = vec![Outcome::Fetched { changed: true }];
        let seen = daemon.fetcher.changes();
        let _first = daemon.watch("app/a");
        tokio::time::sleep(Duration::from_secs(10)).await;
        let late = daemon.fetcher.watch("app/b".into(), None, seen);
        assert!(is_told(&late).await);
        let fresh = daemon.watch("app/b");
        assert!(!is_told(&fresh).await);
    }

    /// A git action has the repository: tried again soon, not an interval
    /// later.
    #[tokio::test(start_paused = true)]
    async fn a_repository_someone_works_in_is_tried_again_soon() {
        let daemon = Daemon::new(ON);
        daemon.git.told().outcomes = vec![Outcome::Busy, Outcome::Busy];
        let _watching = daemon.watch("app/a");
        tokio::time::sleep(MINUTE).await;
        assert_eq!(daemon.fetches(), [0, 6, 12]);
    }

    /// Twice as long after each failure, up to a quarter of an hour, until
    /// one succeeds; nobody is told.
    #[tokio::test(start_paused = true)]
    async fn failures_are_waited_out_longer_each_time() {
        let daemon = Daemon::new(ON);
        daemon.git.told().outcomes = vec![Outcome::Failed("offline".into()); 6];
        let watching = daemon.watch("app/a");
        tokio::time::sleep(MINUTE * 65).await;
        let fetches = daemon.fetches();
        let waits: Vec<u64> = fetches.windows(2).map(|two| two[1] - two[0] - 1).collect();
        assert_eq!(waits[..7], [120, 240, 480, 900, 900, 900, 60]);
        assert!(!is_told(&watching).await);
        let hourly = Duration::from_secs(3600);
        assert_eq!(wait(hourly, 3, Duration::from_secs(1)), hourly);
    }

    /// The two never have a repository at once: a git action waits for the
    /// fetch, and a fetch does not start while there is one. Git actions of
    /// several threads do not wait for each other.
    #[tokio::test]
    async fn a_fetch_and_a_git_action_never_have_a_repository_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let git = Git::find().unwrap();
        let init = oneiric_process::Spawn::background(git.program())
            .current_dir(dir.path())
            .args(["init", "-q"])
            .run();
        assert!(init.unwrap().success());
        let repositories = Repositories::default();
        let common = git.common_dir(dir.path()).unwrap();
        let first = repositories.work_in(dir.path()).await.unwrap();
        let second = repositories.work_in(dir.path()).await.unwrap();
        drop(first);
        assert!(repositories.fetch_in(&common).is_none());
        let users = UsersGit(repositories.clone());
        let busy = users.fetch(common.clone(), Vec::new()).await;
        assert_eq!(busy, Outcome::Busy);
        drop(second);
        let fetching = repositories.fetch_in(&common).unwrap();
        let mut action = Box::pin(repositories.work_in(dir.path()));
        let waited = tokio::time::timeout(Duration::from_millis(500), action.as_mut());
        assert!(waited.await.is_err(), "it waits for the fetch");
        drop(fetching);
        assert!(action.await.is_some());
        let nowhere = tempfile::tempdir().unwrap();
        assert!(repositories.work_in(nowhere.path()).await.is_none());
    }
}
