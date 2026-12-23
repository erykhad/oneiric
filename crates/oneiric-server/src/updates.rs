//! Oneiric's own updates (ADR 0030): when to check, what clients are told,
//! and handing the daemon over to the updater once a client asks.
//!
//! The daemon does none of the work itself: an [`Updater`] looks at the
//! install, checks for a release, stages it and takes over. In `oneiricd`
//! that is the installed `oneiric-updater` ([`InstalledUpdater`]), run as a
//! process of its own; tests put a fake in its place.
//!
//! [`Updates::start`] looks at the install at once (a version may be staged
//! from before, the last update may have failed, or one may be left half
//! done, which `recover` ends), then checks [`UpdateOptions::first_after`]
//! later and every [`UpdateOptions::every`], for as long as `updates.auto`
//! is on, and whenever a client asks. What it finds is a
//! [`WireUpdate`] in a `watch` channel. A version that is ready stays ready
//! whatever a later check says short of "there is none", so a lost
//! connection to GitHub never takes the offer away; one that was tried and
//! failed is not offered again until a client asks for a check.
//!
//! Nothing is installed without a client's [`Updates::install`]. That moves
//! `ready` to `installing` in one step, so of two clicks, or two clients,
//! one starts the updater. Once it has durably recorded the update,
//! [`Updates::handed_over`] completes and the daemon stops; if it refuses,
//! the version is ready again and the daemon runs on.

use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use oneiric_install::updater::{ReleaseReport, UpdaterStatus};
use oneiric_protocol::updates::{WireNoUpdates, WireUpdate, WireUpdateState};
use oneiric_settings::Loaded;
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

mod installed;

pub use installed::{InstalledUpdater, Recovered, recover_at_start};

/// What an [`Updater`] is asked, on its way: `Err` says for people why
/// there is no answer.
pub type Asked<T> = Pin<Box<dyn Future<Output = Result<T, String>> + Send>>;

/// What does the work of an update. Dropping what it was asked ends it.
pub trait Updater: Send + Sync + 'static {
    /// How the install stands. No network.
    fn status(&self) -> Asked<UpdaterStatus>;
    /// Whether a newer release is offered.
    fn check(&self) -> Asked<ReleaseReport>;
    /// Download, verify and unpack it.
    fn stage(&self) -> Asked<ReleaseReport>;
    /// End an update an updater that died left half done; an error while
    /// another updater runs.
    fn recover(&self) -> Asked<()>;
    /// Start switching to the staged `version`. `Ok` once the update is
    /// durably recorded and only waits for this daemon to exit.
    fn hand_over(&self, version: String) -> Asked<()>;
}

/// When the daemon checks.
#[derive(Debug, Clone, Copy)]
pub struct UpdateOptions {
    /// How long after it started it checks first.
    pub first_after: Duration,
    /// How long after one check the next one starts.
    pub every: Duration,
    /// How long it waits for another updater to end before it looks again.
    pub look_again: Duration,
    /// The wall clock, in milliseconds since the Unix epoch.
    pub now_ms: fn() -> u64,
}

impl Default for UpdateOptions {
    fn default() -> Self {
        Self {
            first_after: Duration::from_secs(10),
            every: Duration::from_secs(60 * 60),
            look_again: Duration::from_secs(2),
            now_ms: || {
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|since| u64::try_from(since.as_millis()).unwrap_or(u64::MAX))
                    .unwrap_or_default()
            },
        }
    }
}

/// How often it looks again while another updater runs, before it says so.
const LOOKS: u32 = 30;
/// How long the daemon stays after the updater took over, so the client
/// that asked still gets its reply.
const FAREWELL: Duration = Duration::from_millis(200);

/// The daemon's own updates, for its connections. Clones share them; the
/// checks stop once every clone is dropped.
#[derive(Clone)]
pub struct Updates {
    shared: Arc<Shared>,
    _checks: Option<Arc<AbortOnDrop>>,
}

struct Shared {
    now: watch::Sender<WireUpdate>,
    /// Woken when a client asks for a check.
    asked: Notify,
    /// The updater has taken over.
    handed_over: watch::Sender<bool>,
    updater: Option<Arc<dyn Updater>>,
}

struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Why [`Updates::install`] did nothing, for people.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NotInstalled {
    /// No version is ready.
    Rejected(String),
    /// The updater did not take over.
    Failed(String),
}

impl Shared {
    fn new(version: String, state: WireUpdateState, updater: Option<Arc<dyn Updater>>) -> Self {
        Self {
            now: watch::channel(WireUpdate { version, state }).0,
            asked: Notify::new(),
            handed_over: watch::channel(false).0,
            updater,
        }
    }

    fn state(&self) -> WireUpdateState {
        self.now.borrow().state.clone()
    }

    /// Say `state`, unless a version is being installed: a check that was
    /// still running says nothing about that.
    fn say(&self, state: WireUpdateState) {
        self.now.send_if_modified(|now| {
            let news =
                now.state != state && !matches!(now.state, WireUpdateState::Installing { .. });
            if news {
                now.state = state;
            }
            news
        });
    }
}

impl Updates {
    /// Updates that never come: a daemon of `version` that cannot update,
    /// for `reason`.
    pub fn unavailable(version: impl Into<String>, reason: WireNoUpdates) -> Self {
        let state = WireUpdateState::Unavailable { reason };
        Self {
            shared: Arc::new(Shared::new(version.into(), state, None)),
            _checks: None,
        }
    }

    /// Updates of a daemon of `version` through `updater`, following
    /// `updates.auto` in `settings`, on the current tokio runtime.
    pub fn start(
        version: impl Into<String>,
        updater: impl Updater,
        settings: watch::Receiver<Loaded>,
        options: UpdateOptions,
    ) -> Self {
        let updater: Arc<dyn Updater> = Arc::new(updater);
        let state = WireUpdateState::Unchecked;
        let shared = Arc::new(Shared::new(version.into(), state, Some(updater.clone())));
        let checks = Checks {
            shared: Arc::clone(&shared),
            updater,
            options,
            failed: None,
        };
        let task = tokio::spawn(checks.run(settings));
        Self {
            shared,
            _checks: Some(Arc::new(AbortOnDrop(task))),
        }
    }

    /// Follow how the daemon stands with a newer version.
    pub(crate) fn watch(&self) -> watch::Receiver<WireUpdate> {
        self.shared.now.subscribe()
    }

    /// Whether a version is being installed: this daemon is about to stop.
    pub(crate) fn installing(&self) -> bool {
        matches!(self.shared.state(), WireUpdateState::Installing { .. })
    }

    /// Check now, whatever `updates.auto` says; nothing while a check runs
    /// already, or one makes no sense.
    pub(crate) fn check_now(&self) {
        let idle = matches!(
            self.shared.state(),
            WireUpdateState::Unchecked
                | WireUpdateState::UpToDate { .. }
                | WireUpdateState::Ready { .. }
                | WireUpdateState::CheckFailed { .. }
                | WireUpdateState::InstallFailed { .. }
        );
        if idle {
            self.shared.asked.notify_one();
        }
    }

    /// Hand the daemon over to the updater, to switch to the version that
    /// is ready. `Ok` too while that is under way already. Goes on if the
    /// caller goes away.
    pub(crate) async fn install(&self) -> Result<(), NotInstalled> {
        let mut ready = None;
        let mut under_way = false;
        self.shared.now.send_if_modified(|now| {
            match &now.state {
                WireUpdateState::Ready { version } => {
                    ready = Some(version.clone());
                    now.state = WireUpdateState::Installing {
                        version: version.clone(),
                    };
                }
                WireUpdateState::Installing { .. } => under_way = true,
                _ => {}
            }
            ready.is_some()
        });
        if under_way {
            return Ok(());
        }
        let (Some(version), Some(updater)) = (ready, &self.shared.updater) else {
            return Err(NotInstalled::Rejected(
                "no update is ready to install".to_owned(),
            ));
        };
        let handing_over = updater.hand_over(version.clone());
        let shared = Arc::clone(&self.shared);
        let handed_over = tokio::spawn(async move {
            match handing_over.await {
                Ok(()) => {
                    tracing::info!(%version, "the updater takes over; oneiricd exits for it");
                    tokio::spawn(async move {
                        tokio::time::sleep(FAREWELL).await;
                        shared.handed_over.send_replace(true);
                    });
                    Ok(())
                }
                Err(reason) => {
                    tracing::warn!(%version, %reason, "the updater did not take over");
                    shared.now.send_modify(|now| {
                        now.state = WireUpdateState::Ready { version };
                    });
                    Err(NotInstalled::Failed(reason))
                }
            }
        });
        handed_over
            .await
            .unwrap_or_else(|err| Err(NotInstalled::Failed(err.to_string())))
    }

    /// Completes once the updater has taken over and waits for the daemon
    /// to exit; never otherwise.
    pub async fn handed_over(&self) {
        let mut handed_over = self.shared.handed_over.subscribe();
        if handed_over.wait_for(|done| *done).await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// The task that looks at the install and checks for releases.
struct Checks {
    shared: Arc<Shared>,
    updater: Arc<dyn Updater>,
    options: UpdateOptions,
    /// The version that was tried last and failed, and why: not offered
    /// again until a client asks.
    failed: Option<(String, String)>,
}

/// What looking at the install came to.
enum Looked {
    /// It is as this daemon expects.
    Fine(UpdaterStatus),
    /// Not this time, and why.
    Failed(String),
    /// This daemon never updates.
    Never(WireNoUpdates),
}

impl Checks {
    async fn run(mut self, mut settings: watch::Receiver<Loaded>) {
        let mut due = Instant::now() + self.options.first_after;
        match self.look().await {
            Looked::Never(reason) => return self.never(reason),
            Looked::Failed(reason) => self.check_failed(reason),
            Looked::Fine(status) => {
                self.failed = failure_of(&status);
                let failed = self.failed.as_ref().map(|(version, _)| version);
                match status.staged {
                    Some(version) if Some(&version) != failed => {
                        self.shared.say(WireUpdateState::Ready { version });
                    }
                    _ => self.say_failed_install(),
                }
            }
        }
        let mut followed = true;
        loop {
            let auto = settings.borrow_and_update().settings.updates.auto;
            let asked = tokio::select! {
                () = self.shared.asked.notified() => true,
                () = tokio::time::sleep_until(due), if auto => false,
                changed = settings.changed(), if followed => {
                    followed = changed.is_ok();
                    continue;
                }
            };
            let mut now = self.shared.now.subscribe();
            let installing =
                now.wait_for(|now| matches!(now.state, WireUpdateState::Installing { .. }));
            let never = tokio::select! {
                biased;
                // What this check still runs is ended: it would be in the
                // way of the updater that takes over.
                _ = installing => None,
                never = self.check(asked) => never,
            };
            if let Some(reason) = never {
                return self.never(reason);
            }
            due = Instant::now() + self.options.every;
        }
    }

    fn never(&self, reason: WireNoUpdates) {
        tracing::info!(?reason, "oneiricd does not update itself");
        self.shared.say(WireUpdateState::Unavailable { reason });
    }

    /// Ask how the install stands, first ending an update that was left
    /// half done, or waiting for the updater that is ending it now (the one
    /// that started this very daemon, say).
    async fn look(&self) -> Looked {
        let own = self.shared.now.borrow().version.clone();
        for _ in 0..LOOKS {
            let status = match self.updater.status().await {
                Ok(status) => status,
                Err(reason) => return Looked::Failed(reason),
            };
            if !status.has_key {
                return Looked::Never(WireNoUpdates::NoKey);
            }
            if status.pending.is_some() {
                if let Err(reason) = self.updater.recover().await {
                    tracing::debug!(%reason, "an update is not over yet");
                    tokio::time::sleep(self.options.look_again).await;
                }
                continue;
            }
            return match &status.current {
                Some(current) if *current != own => Looked::Never(WireNoUpdates::Superseded {
                    version: current.clone(),
                }),
                Some(_) => Looked::Fine(status),
                None => Looked::Failed("the install names no current version".to_owned()),
            };
        }
        Looked::Failed("another update is still in progress".to_owned())
    }

    /// Check, and stage what is new; `Some` if this daemon never updates
    /// after all.
    async fn check(&mut self, asked: bool) -> Option<WireNoUpdates> {
        let ready = match self.shared.state() {
            WireUpdateState::Ready { version } => Some(version),
            _ => None,
        };
        if asked {
            self.failed = None;
        }
        // While one is ready, or failed, that stays said.
        let quiet = ready.is_some() || self.failed.is_some();
        if !quiet {
            self.shared.say(WireUpdateState::Checking);
        }
        match self.look().await {
            Looked::Never(reason) => return Some(reason),
            Looked::Failed(reason) => {
                self.check_failed(reason);
                return None;
            }
            Looked::Fine(_) => {}
        }
        let version = match self.updater.check().await {
            Ok(ReleaseReport::Available { version } | ReleaseReport::Staged { version }) => version,
            other => {
                self.nothing_new(other);
                return None;
            }
        };
        if ready.as_ref() == Some(&version) {
            return None;
        }
        if self
            .failed
            .as_ref()
            .is_some_and(|(failed, _)| *failed == version)
        {
            return None;
        }
        if ready.is_none() {
            self.shared.say(WireUpdateState::Downloading {
                version: version.clone(),
            });
        }
        tracing::info!(%version, "downloading an update");
        match self.updater.stage().await {
            Ok(ReleaseReport::Staged { version }) => {
                tracing::info!(%version, "an update is ready");
                self.failed = None;
                self.shared.say(WireUpdateState::Ready { version });
            }
            other => self.nothing_new(other),
        }
        None
    }

    /// Say what a check that brought no version found.
    fn nothing_new(&self, found: Result<ReleaseReport, String>) {
        match found {
            // What went wrong stays said until the user asks for more.
            Ok(ReleaseReport::UpToDate | ReleaseReport::NotInRollout { .. })
                if self.failed.is_some() => {}
            Ok(ReleaseReport::UpToDate | ReleaseReport::NotInRollout { .. }) => {
                self.shared.say(WireUpdateState::UpToDate {
                    checked_at_ms: (self.options.now_ms)(),
                });
            }
            Ok(ReleaseReport::Failed { reason }) | Err(reason) => self.check_failed(reason),
            Ok(ReleaseReport::Available { version } | ReleaseReport::Staged { version }) => {
                self.check_failed(format!("{version} is offered but was not staged"));
            }
        }
    }

    /// Say that a check failed, unless there is more to say than that: a
    /// version is ready, or was tried and failed.
    fn check_failed(&self, reason: String) {
        tracing::warn!(%reason, "checking for an update failed");
        if self.failed.is_some() {
            self.say_failed_install();
        } else if !matches!(self.shared.state(), WireUpdateState::Ready { .. }) {
            self.shared.say(WireUpdateState::CheckFailed { reason });
        }
    }

    fn say_failed_install(&self) {
        if let Some((version, reason)) = self.failed.clone() {
            self.shared
                .say(WireUpdateState::InstallFailed { version, reason });
        }
    }
}

/// The version the last update tried from this one, and why it failed.
fn failure_of(status: &UpdaterStatus) -> Option<(String, String)> {
    let last = status.last.as_ref()?;
    // One tried from another version says nothing about this one.
    (Some(&last.from) == status.current.as_ref())
        .then(|| Some((last.to.clone(), last.failure.clone()?)))
        .flatten()
}
