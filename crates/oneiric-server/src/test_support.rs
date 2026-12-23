//! An in-process daemon for tests in this and other crates, behind the
//! `test-support` feature: enable it only from `[dev-dependencies]` (or
//! another crate's `test-support` feature), never in a shipped build. It
//! wires the engine and the server as `oneiricd` does, with a settings
//! file of its own in a temporary directory ([`TestDaemon::settings_file`]),
//! and the plan usage read from a [`FakeUsage`] and Claude's setup from a
//! [`FakeStatus`], never from the real `claude`, and GitHub from a
//! [`FakeGh`] (by default one that is not installed), never the real
//! `gh`. By default it runs no effects and drafts no commit message (as
//! with no `claude` installed);
//! one started with [`TestDaemon::start_on_disk_with_claude`] runs turns
//! on a fake `claude` that plays recordings ([`FakeClaude`]) and drafts
//! with it.

// Tests may panic on setup failure; that is the point of a test helper.
#![allow(clippy::expect_used)]
// This module defines TestDaemon, which clippy.toml keeps out of src/ elsewhere.
#![allow(clippy::disallowed_types)]

use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use oneiric_core::{Effect, Timestamp};
use oneiric_engine::{Clock, EffectContext, EffectFuture, EngineHandle, Executor};
pub use oneiric_github::testing::{FakeGh, recorded};
pub use oneiric_github::{Checks, IssueText, OpenPull, PrState, PullRequest, Review};
use oneiric_install::updater::{ReleaseReport, UpdaterStatus};
use oneiric_protocol::settings::SettingOverride;
use oneiric_protocol::updates::WireNoUpdates;
pub use oneiric_provider_claude::testing::{
    Drafted, FakeClaude, NOT_LOGGED_IN_OUTPUT, Recorded, draft_output,
};
use oneiric_provider_claude::{
    ChangesToDescribe, CommandLister, CommandsError, CommitDrafter, DraftError, Drafting, Listing,
    MonitorOptions, StatusFeed, StatusOptions, StatusSource, UsageFeed, UsageSource,
};
pub use oneiric_provider_claude::{
    ClaudeConfig, ClaudeStatus, CommandOrigin, FindError, FoundBy, ModelInfo, PermissionMode,
    PlanUsage, PlanWindow, Program, SignIn, SlashCommand, Version, VersionError, VersionStatus,
    WindowStatus,
};
use oneiric_settings::Watched;
use oneiric_store::Store;
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

/// A clock that always returns the same instant, for stable snapshots.
pub struct FixedClock(pub Timestamp);

impl Clock for FixedClock {
    fn now(&self) -> Timestamp {
        self.0
    }
}

/// How often a test daemon reads a [`FakeUsage`] while a client watches:
/// quickly, so a test sees a change without waiting minutes.
pub const FAKE_USAGE_INTERVAL: Duration = Duration::from_millis(50);

/// How often a test daemon reads its [`FakeGh`]'s pull requests while a
/// client watches: quickly, so a test sees a change without asking.
pub const FAKE_GITHUB_INTERVAL: Duration = Duration::from_millis(200);

/// How long a second of `git.autoFetchInterval` lasts in a test daemon:
/// its minute is over in little more than half a second.
pub const FAKE_FETCH_SECOND: Duration = Duration::from_millis(10);

/// The test daemon's time, in milliseconds since the Unix epoch: every
/// event and every usage read is at this instant.
const FIXED_NOW_MS: u64 = 1_000;

/// Plan usage for a test daemon, in place of asking the real `claude`
/// (which would use the person's own login). Clones share the value; the
/// daemon reads it again every [`FAKE_USAGE_INTERVAL`] while watched.
#[derive(Clone)]
pub struct FakeUsage(Arc<Mutex<Result<PlanUsage, String>>>);

impl FakeUsage {
    pub fn new(usage: PlanUsage) -> Self {
        Self(Arc::new(Mutex::new(Ok(usage))))
    }

    /// What the next reads give: the usage, or a failed read and why.
    pub fn set(&self, next: Result<PlanUsage, String>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = next;
    }
}

impl UsageSource for FakeUsage {
    async fn probe(&self) -> Result<PlanUsage, String> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// Claude's setup for a test daemon, in place of checking the real
/// `claude`. Clones share the status, and keep the settings each check ran
/// with, so a test sees what the daemon's settings gave the check.
#[derive(Clone)]
pub struct FakeStatus {
    status: Arc<Mutex<ClaudeStatus>>,
    checks: Arc<Mutex<Vec<ClaudeConfig>>>,
}

impl FakeStatus {
    pub fn new(status: ClaudeStatus) -> Self {
        Self {
            status: Arc::new(Mutex::new(status)),
            checks: Arc::default(),
        }
    }

    /// No `claude` anywhere, as on a machine without it.
    pub fn not_installed() -> Self {
        Self::new(ClaudeStatus {
            program: Program::Missing {
                error: FindError::NotInstalled,
                explicit: None,
            },
            sign_in: SignIn::Unknown,
            models: Vec::new(),
        })
    }

    /// What the next checks find.
    pub fn set(&self, next: ClaudeStatus) {
        *self.status.lock().unwrap_or_else(PoisonError::into_inner) = next;
    }

    /// The settings of every check so far, in order.
    pub fn checks(&self) -> Vec<ClaudeConfig> {
        self.checks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl StatusSource for FakeStatus {
    async fn check(&self, config: &ClaudeConfig) -> ClaudeStatus {
        self.checks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(config.clone());
        self.status
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// The version a test daemon with a [`FakeUpdater`] is.
pub const FAKE_VERSION: &str = "0.1.0";

/// An updater for a test daemon, in place of the installed one: it answers
/// what a test tells it to, and starts nothing. Clones share the answers.
#[derive(Clone)]
pub struct FakeUpdater(Arc<Mutex<FakeInstall>>);

/// What a [`FakeUpdater`] answers, and what it was asked.
#[derive(Debug, Clone)]
pub struct FakeInstall {
    pub status: Result<UpdaterStatus, String>,
    pub check: Result<ReleaseReport, String>,
    pub stage: Result<ReleaseReport, String>,
    /// How long staging takes, for a test that watches it.
    pub stage_takes: Duration,
    pub hand_over: Result<(), String>,
    /// How long that takes.
    pub hand_over_takes: Duration,
    pub recover: Result<(), String>,
    pub checks: u32,
    pub stages: u32,
    pub recovers: u32,
    /// The versions it was handed the daemon over for.
    pub handed_over: Vec<String>,
}

impl FakeUpdater {
    /// [`FAKE_VERSION`] installed, and nothing newer out.
    pub fn up_to_date() -> Self {
        Self(Arc::new(Mutex::new(FakeInstall {
            status: Ok(UpdaterStatus {
                current: Some(FAKE_VERSION.into()),
                has_key: true,
                ..UpdaterStatus::default()
            }),
            check: Ok(ReleaseReport::UpToDate),
            stage: Ok(ReleaseReport::UpToDate),
            stage_takes: Duration::ZERO,
            hand_over_takes: Duration::ZERO,
            hand_over: Ok(()),
            recover: Ok(()),
            checks: 0,
            stages: 0,
            recovers: 0,
            handed_over: Vec::new(),
        })))
    }

    /// [`FAKE_VERSION`] installed, and `version` out.
    pub fn offering(version: &str) -> Self {
        let updater = Self::up_to_date();
        updater.with(|install| install.offer(version));
        updater
    }

    /// Read, or change, what it answers and was asked.
    pub fn with<T>(&self, look: impl FnOnce(&mut FakeInstall) -> T) -> T {
        look(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl FakeInstall {
    /// `version` is out, and can be staged.
    pub fn offer(&mut self, version: &str) {
        self.check = Ok(ReleaseReport::Available {
            version: version.into(),
        });
        self.stage = Ok(ReleaseReport::Staged {
            version: version.into(),
        });
    }
}

impl crate::updates::Updater for FakeUpdater {
    fn status(&self) -> crate::updates::Asked<UpdaterStatus> {
        let answer = self.with(|install| install.status.clone());
        Box::pin(async { answer })
    }

    fn check(&self) -> crate::updates::Asked<ReleaseReport> {
        let answer = self.with(|install| {
            install.checks += 1;
            install.check.clone()
        });
        Box::pin(async { answer })
    }

    fn stage(&self) -> crate::updates::Asked<ReleaseReport> {
        let (answer, takes) = self.with(|install| {
            install.stages += 1;
            (install.stage.clone(), install.stage_takes)
        });
        Box::pin(async move {
            tokio::time::sleep(takes).await;
            answer
        })
    }

    /// Ends what was pending, unless it is told to fail.
    fn recover(&self) -> crate::updates::Asked<()> {
        let answer = self.with(|install| {
            install.recovers += 1;
            if let (Ok(()), Ok(status)) = (&install.recover, &mut install.status) {
                status.pending = None;
            }
            install.recover.clone()
        });
        Box::pin(async { answer })
    }

    fn hand_over(&self, version: String) -> crate::updates::Asked<()> {
        let (answer, takes) = self.with(|install| {
            install.handed_over.push(version);
            (install.hand_over.clone(), install.hand_over_takes)
        });
        Box::pin(async move {
            tokio::time::sleep(takes).await;
            answer
        })
    }
}

/// Drafts no commit message and lists no commands: there is no `claude`,
/// as on a machine without it.
struct NoClaude;

impl CommitDrafter for NoClaude {
    fn draft(&self, _: std::path::PathBuf, _: ChangesToDescribe) -> Drafting {
        Box::pin(async { Err(DraftError::NotFound(FindError::NotInstalled)) })
    }
}

/// What a test daemon's commits asked for, kept across restarts.
type Effects = Arc<Mutex<Vec<Effect>>>;

/// The daemon's own executor, with every effect noted as it is asked for.
struct Noting {
    executor: crate::DaemonExecutor,
    effects: Effects,
}

impl Executor for Noting {
    fn run(&self, effect: &Effect, ctx: EffectContext) -> EffectFuture {
        self.effects
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(effect.clone());
        self.executor.run(effect, ctx)
    }
}

impl CommandLister for NoClaude {
    fn list(&self, _: std::path::PathBuf) -> Listing {
        Box::pin(async { Err(CommandsError::NotFound(FindError::NotInstalled)) })
    }
}

/// A daemon on a loopback port of its own ([`listen`]), by default with an in-memory
/// store. One started on disk ([`TestDaemon::start_on_disk`]) can be
/// restarted on the same port, keeping its log or with a fresh one, so a
/// client's reconnect and resume can be tested.
pub struct TestDaemon {
    addr: SocketAddr,
    running: Running,
    /// The directory of an on-disk daemon's databases.
    dir: Option<tempfile::TempDir>,
    /// Which database file in `dir` is current; a wipe moves to the next.
    generation: u32,
    /// Holds the settings file; kept across restarts.
    config: tempfile::TempDir,
    settings: Watched,
    /// What outranks the settings file, as `RUST_LOG` does in `oneiricd`.
    overrides: Vec<(String, SettingOverride)>,
    /// What runs turns, kept across restarts; none without one.
    executor: Option<crate::ClaudeExecutor>,
    /// Where threads' worktrees go; kept across restarts.
    worktrees: tempfile::TempDir,
    /// The plan usage; kept across restarts.
    usage: UsageFeed,
    /// Claude's setup; kept across restarts.
    providers: StatusFeed,
    /// What drafts commit messages; kept across restarts.
    drafter: Arc<dyn CommitDrafter>,
    commands: Arc<dyn CommandLister>,
    /// Where the images clients paste are kept.
    images: tempfile::TempDir,
    /// Threads' terminals: new ones after a restart, which find what the
    /// last ones kept.
    terminals: crate::Terminals,
    /// The settings for Claude its executor follows, once it has one.
    claude_config: Option<oneiric_provider_claude::ConfigFeed>,
    /// What reads GitHub; kept across restarts.
    github: crate::GithubServices,
    effects: Effects,
    /// Its own updates; unavailable without an updater.
    updates: crate::Updates,
}

/// Terminals that keep what they show next to `config`'s settings.
fn terminals(config: &tempfile::TempDir, settings: &Watched) -> crate::Terminals {
    crate::Terminals::new(&config.path().join("state"), settings.subscribe())
}

struct Running {
    task: JoinHandle<()>,
    /// Told once `task` no longer serves.
    served: oneshot::Receiver<()>,
    stop: Option<oneshot::Sender<()>>,
    /// Stopped after the server, so the store is closed before the next
    /// daemon opens it.
    engine: Option<EngineHandle>,
}

impl TestDaemon {
    pub async fn start() -> Self {
        Self::start_with(Store::open_in_memory().expect("in-memory store")).await
    }

    /// A daemon on `store` (a file a test has prepared, say).
    pub async fn start_with(store: Store) -> Self {
        Self::start_overridden(store, Vec::new()).await
    }

    /// An in-memory daemon whose plan usage is `usage`'s.
    pub async fn start_with_usage(usage: FakeUsage) -> Self {
        let store = Store::open_in_memory().expect("in-memory store");
        Self::start_full(store, Vec::new(), usage, FakeStatus::not_installed()).await
    }

    /// An in-memory daemon whose Claude setup is `status`'s.
    pub async fn start_with_provider_status(status: FakeStatus) -> Self {
        let store = Store::open_in_memory().expect("in-memory store");
        let usage = FakeUsage::new(PlanUsage::unavailable());
        Self::start_full(store, Vec::new(), usage, status).await
    }

    /// An in-memory daemon whose GitHub is `gh`'s, read every
    /// [`FAKE_GITHUB_INTERVAL`] while a client watches.
    pub async fn start_with_github(gh: FakeGh) -> Self {
        let mut daemon = Self::start().await;
        daemon.github = github_services(gh);
        // Started again with the fake in place, on a fresh in-memory log.
        let store = Store::open_in_memory().expect("in-memory store");
        daemon.run_again(store).await;
        daemon
    }

    /// A daemon of [`FAKE_VERSION`], on disk, that updates itself through
    /// `updater`, checking when `options` say. It stops once the updater has
    /// taken over; [`Self::restart_as`] is what comes back.
    pub async fn start_with_updater(
        updater: FakeUpdater,
        options: crate::updates::UpdateOptions,
    ) -> Self {
        let mut daemon = Self::start_on_disk().await;
        daemon.restart_as(FAKE_VERSION, updater, options).await;
        daemon
    }

    /// Stop the daemon, if it has not stopped, and start it again on the
    /// same port and the same log as one of `version`.
    pub async fn restart_as(
        &mut self,
        version: &str,
        updater: FakeUpdater,
        options: crate::updates::UpdateOptions,
    ) {
        let settings = self.settings.subscribe();
        self.updates = crate::Updates::start(version, updater, settings, options);
        self.restart().await;
    }

    /// Wait (up to 10 s) until the daemon has stopped by itself.
    pub async fn until_stopped(&mut self) {
        tokio::time::timeout(Duration::from_secs(10), &mut self.running.served)
            .await
            .expect("the daemon never stopped")
            .expect("the daemon's end is told");
    }

    /// An in-memory daemon where `overrides` outrank its settings file, as
    /// `RUST_LOG` outranks `log.level` in `oneiricd`.
    pub async fn start_with_overrides(overrides: Vec<(String, SettingOverride)>) -> Self {
        let store = Store::open_in_memory().expect("in-memory store");
        Self::start_overridden(store, overrides).await
    }

    /// Without a usage of its own a daemon has no plan limits to show, as
    /// for an API key.
    async fn start_overridden(store: Store, overrides: Vec<(String, SettingOverride)>) -> Self {
        let usage = FakeUsage::new(PlanUsage::unavailable());
        Self::start_full(store, overrides, usage, FakeStatus::not_installed()).await
    }

    async fn start_full(
        store: Store,
        overrides: Vec<(String, SettingOverride)>,
        usage: FakeUsage,
        status: FakeStatus,
    ) -> Self {
        // A fixed clock, as for the engine: a read that finds what the last
        // one found changes nothing, so clients hear only of real changes.
        let usage = oneiric_provider_claude::monitor_usage(
            usage,
            MonitorOptions {
                interval: FAKE_USAGE_INTERVAL,
                now_ms: || FIXED_NOW_MS,
            },
        );
        let listener = listen().await;
        let addr = listener.local_addr().expect("local addr");
        let config = tempfile::tempdir().expect("temporary directory");
        let settings = Watched::start(config.path().join(oneiric_settings::FILE_NAME));
        let providers = oneiric_provider_claude::monitor_status(
            status,
            crate::DaemonSettings::of(&settings).claude_config(),
            StatusOptions {
                now_ms: || FIXED_NOW_MS,
            },
        );
        let terminals = terminals(&config, &settings);
        let mut daemon = Self {
            addr,
            running: Running::idle(),
            dir: None,
            generation: 0,
            config,
            settings,
            overrides,
            executor: None,
            worktrees: tempfile::tempdir().expect("temporary directory"),
            usage,
            providers,
            drafter: Arc::new(NoClaude),
            commands: Arc::new(NoClaude),
            images: tempfile::tempdir().expect("temporary directory"),
            terminals,
            claude_config: None,
            github: github_services(FakeGh::not_installed()),
            effects: Effects::default(),
            updates: crate::Updates::unavailable(
                env!("CARGO_PKG_VERSION"),
                WireNoUpdates::Development,
            ),
        };
        daemon.running = Running::serve(
            listener,
            store,
            daemon.daemon_settings(),
            daemon.claude_services(),
            daemon.github.clone(),
            crate::DaemonExecutor::new(
                None,
                daemon.worktrees.path().to_owned(),
                daemon.drafter.clone(),
                Arc::clone(&daemon.github.gh),
                daemon.terminals.clone(),
                &daemon.daemon_settings(),
            ),
            Arc::clone(&daemon.effects),
            daemon.terminals.clone(),
            daemon.updates.clone(),
        );
        daemon
    }

    fn claude_services(&self) -> crate::ClaudeServices {
        crate::ClaudeServices {
            usage: self.usage.clone(),
            providers: self.providers.clone(),
            drafter: self.drafter.clone(),
            commands: self.commands.clone(),
            images: self.images.path().to_owned(),
        }
    }

    fn daemon_settings(&self) -> crate::DaemonSettings {
        self.overrides.iter().fold(
            crate::DaemonSettings::of(&self.settings),
            |settings, (key, by)| settings.overridden(key, by.clone()),
        )
    }

    /// A daemon whose log is a file in a temporary directory.
    pub async fn start_on_disk() -> Self {
        let dir = tempfile::tempdir().expect("temporary directory");
        let store = Store::open(&dir.path().join("state-0.sqlite")).expect("store");
        let mut daemon = Self::start_with(store).await;
        daemon.dir = Some(dir);
        daemon
    }

    /// A daemon on disk whose turns run on `claude`, a fake that plays
    /// recordings (it keeps the options of every launch, so a test can see
    /// what was resumed), and which drafts commit messages with it
    /// ([`FakeClaude::drafting`]).
    pub async fn start_on_disk_with_claude(claude: FakeClaude) -> Self {
        let mut daemon = Self::start_on_disk().await;
        // Threads start with the model and mode its settings file gives.
        let config = crate::DaemonSettings::of(&daemon.settings).claude_config();
        daemon.claude_config = Some(config);
        daemon.drafter = Arc::new(claude.clone());
        daemon.commands = Arc::new(claude.clone());
        daemon.executor = Some(crate::ClaudeExecutor::with_settings(
            claude,
            &crate::DaemonSettings::of(&daemon.settings),
        ));
        // Started again on the same log with the executor in place.
        daemon.restart().await;
        daemon
    }

    /// Wait (up to 10 s) until the settings for Claude the executor of a
    /// daemon started with a fake `claude` follows satisfy `done`: a
    /// change to the settings file has reached it.
    pub async fn until_claude_config(&self, done: impl Fn(&ClaudeConfig) -> bool) {
        let mut config = self
            .claude_config
            .clone()
            .expect("a daemon started with a fake claude");
        tokio::time::timeout(Duration::from_secs(10), config.wait_for(|c| done(c)))
            .await
            .expect("the settings for Claude never changed so")
            .expect("the settings are followed");
    }

    /// Wait (up to 10 s) until the settings the daemon follows satisfy
    /// `done`: a change to the settings file has reached it.
    pub async fn until_settings(
        &self,
        done: impl Fn(&oneiric_protocol::settings::Settings) -> bool,
    ) {
        let mut settings = self.settings.subscribe();
        tokio::time::timeout(
            Duration::from_secs(10),
            settings.wait_for(|loaded| done(&loaded.settings)),
        )
        .await
        .expect("the settings never changed so")
        .expect("the settings are followed");
    }

    pub fn url(&self) -> String {
        format!("ws://{}/ws", self.addr)
    }

    /// The folder threads' worktrees go in (`worktrees` in `oneiricd`'s
    /// state directory).
    pub fn worktrees(&self) -> &std::path::Path {
        self.worktrees.path()
    }

    /// The daemon's `settings.json` (absent until a test writes it). The
    /// daemon follows changes to it, as `oneiricd` does.
    pub fn settings_file(&self) -> std::path::PathBuf {
        self.config.path().join(oneiric_settings::FILE_NAME)
    }

    /// Every event in an on-disk daemon's log, read beside it.
    pub fn events(&self) -> Vec<oneiric_core::Event> {
        let store = self.reopen(self.generation);
        let latest = store.latest_seq().expect("latest seq");
        let read = store
            .read_after(0, usize::try_from(latest).expect("a small log"))
            .expect("read the log");
        read.into_iter().map(|stored| stored.event).collect()
    }

    /// Every effect the daemon's commits asked for so far, in order, since
    /// it first started.
    pub fn effects(&self) -> Vec<Effect> {
        self.effects
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Stop the daemon (closing every connection) and start it again on the
    /// same port and the same log.
    pub async fn restart(&mut self) {
        let store = self.reopen(self.generation);
        self.run_again(store).await;
    }

    /// Stop the daemon and start it again on the same port with a new,
    /// empty log, as if its state had been wiped.
    pub async fn wipe(&mut self) {
        let store = self.reopen(self.generation + 1);
        self.generation += 1;
        self.run_again(store).await;
    }

    fn reopen(&self, generation: u32) -> Store {
        let dir = self.dir.as_ref().expect("restart needs a daemon on disk");
        Store::open(&dir.path().join(format!("state-{generation}.sqlite"))).expect("store")
    }

    async fn run_again(&mut self, store: Store) {
        self.running.stop().await;
        self.terminals.shut_down();
        self.terminals = terminals(&self.config, &self.settings);
        let listener = TcpListener::bind(self.addr).await.expect("bind again");
        self.running = Running::serve(
            listener,
            store,
            self.daemon_settings(),
            self.claude_services(),
            self.github.clone(),
            crate::DaemonExecutor::new(
                self.executor.clone(),
                self.worktrees.path().to_owned(),
                self.drafter.clone(),
                Arc::clone(&self.github.gh),
                self.terminals.clone(),
                &self.daemon_settings(),
            ),
            Arc::clone(&self.effects),
            self.terminals.clone(),
            self.updates.clone(),
        );
    }
}

/// Where test daemons listen: under the ports a daemon gives its threads
/// (from 20000) and those the system gives out by itself (from 32768 on
/// Linux, 49152 on Windows and macOS).
const PORTS: std::ops::Range<u16> = 10_000..20_000;

/// Listen on a port of [`PORTS`]. A restarted daemon comes back on its
/// port, and one the system had given it could meanwhile be any other
/// program's: the tests, which run at once, take many. Each test's process
/// looks from a place of its own.
async fn listen() -> TcpListener {
    let count = PORTS.end - PORTS.start;
    let own = std::process::id() % u32::from(count);
    let from = u16::try_from(own).expect("less than how many there are");
    for port in (PORTS.start + from..PORTS.end).chain(PORTS.start..PORTS.start + from) {
        if let Ok(listener) = TcpListener::bind(("127.0.0.1", port)).await {
            return listener;
        }
    }
    panic!("no port of {PORTS:?} is free");
}

impl Running {
    /// Nothing running yet.
    fn idle() -> Self {
        Self {
            task: tokio::spawn(async {}),
            served: oneshot::channel().1,
            stop: None,
            engine: None,
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "each is a service of its own the daemon starts"
    )]
    fn serve(
        listener: TcpListener,
        store: Store,
        settings: crate::DaemonSettings,
        claude: crate::ClaudeServices,
        github: crate::GithubServices,
        executor: crate::DaemonExecutor,
        effects: Effects,
        terminals: crate::Terminals,
        updates: crate::Updates,
    ) -> Self {
        let clock = FixedClock(Timestamp::from_millis(FIXED_NOW_MS));
        let streaming = executor.streaming();
        let auto_fetch = crate::AutoFetchServices {
            repositories: executor.repositories(),
            second: FAKE_FETCH_SECOND,
        };
        let executor = Noting { executor, effects };
        let engine = oneiric_engine::spawn(store, clock, executor).expect("engine");
        let (stop, stopped) = oneshot::channel::<()>();
        let served = engine.clone();
        let (end, ended) = oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let handed_over = {
                let updates = updates.clone();
                async move { updates.handed_over().await }
            };
            let shutdown = async move {
                tokio::select! {
                    _ = stopped => {}
                    () = handed_over => {}
                }
            };
            let _ = crate::serve_until(
                listener, served, settings, claude, github, auto_fetch, streaming, terminals,
                updates, shutdown,
            )
            .await;
            let _ = end.send(());
        });
        Self {
            task,
            served: ended,
            stop: Some(stop),
            engine: Some(engine),
        }
    }

    async fn stop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        let _ = (&mut self.task).await;
        if let Some(engine) = self.engine.take() {
            engine.shutdown().await;
        }
    }
}

/// A test daemon's GitHub: `gh`, read every [`FAKE_GITHUB_INTERVAL`], at
/// the daemon's fixed time.
fn github_services(gh: FakeGh) -> crate::GithubServices {
    crate::GithubServices {
        gh: Arc::new(gh),
        interval: FAKE_GITHUB_INTERVAL,
        now_ms: || FIXED_NOW_MS,
    }
}

impl Drop for TestDaemon {
    fn drop(&mut self) {
        self.running.task.abort();
        self.terminals.shut_down();
    }
}
