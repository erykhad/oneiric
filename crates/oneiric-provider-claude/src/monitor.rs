//! Keeping the plan's usage up to date for whoever follows it.
//!
//! [`monitor_usage`] runs a [`UsageSource`] (in the daemon, [`ClaudeUsage`]: find
//! `claude`, ask it, work out the [`PlanUsage`]) when the first follower
//! arrives, then every [`REFRESH_INTERVAL`] while anyone follows, never
//! with nobody following, and never twice at once. The latest
//! [`UsageReport`] is in a `tokio::sync::watch` channel
//! ([`UsageFeed::watch`]).
//!
//! A refresh that fails keeps the last report, marked stale; until one
//! succeeds the report says no usage is available. Usage is not an event:
//! one value per provider, replaced whole, read again after a restart.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::binary::{Claude, VersionStatus};
use crate::config::ConfigFeed;
use crate::probe::{ProbeError, UsageProbe, probe_usage};
use crate::session::SpawnError;
use crate::usage::PlanUsage;
use crate::{Version, VersionError};

/// How often the usage is read again while someone follows it: Zed's
/// interval for its Claude usage meter.
pub const REFRESH_INTERVAL: Duration = Duration::from_secs(5 * 60);

/// Where the usage comes from. `Err` is a refresh that failed (the reason,
/// for the log); a definite "no plan limits" is `Ok`
/// ([`PlanUsage::unavailable`]).
pub trait UsageSource: Send + Sync + 'static {
    fn probe(&self) -> impl Future<Output = Result<PlanUsage, String>> + Send;
}

/// The usage as last read, and when.
#[derive(Debug, Clone, PartialEq)]
pub struct UsageReport {
    pub usage: PlanUsage,
    /// When `usage` was read, in milliseconds since the Unix epoch.
    pub checked_at_ms: u64,
    /// The last refresh failed: `usage` is as read at `checked_at_ms`.
    pub stale: bool,
}

/// How a monitor runs.
#[derive(Debug, Clone, Copy)]
pub struct MonitorOptions {
    /// How long after one refresh the next one starts.
    pub interval: Duration,
    /// The wall clock, in milliseconds since the Unix epoch.
    pub now_ms: fn() -> u64,
}

impl Default for MonitorOptions {
    fn default() -> Self {
        Self {
            interval: REFRESH_INTERVAL,
            now_ms: system_now_ms,
        }
    }
}

pub(crate) fn system_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|since| u64::try_from(since.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or_default()
}

/// Follows a running monitor. Clones follow the same one; it stops once
/// every clone is dropped.
#[derive(Clone)]
pub struct UsageFeed {
    shared: Arc<Shared>,
    _task: Arc<AbortOnDrop>,
}

struct Shared {
    /// `None` until the first refresh ends.
    latest: watch::Sender<Option<UsageReport>>,
    /// Woken when someone starts following.
    follower: Notify,
}

pub(crate) struct AbortOnDrop(pub(crate) JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl UsageFeed {
    /// Follow the usage: the receiver holds the latest report (`None`
    /// before the first refresh has ended) and sees every change. A refresh
    /// starts at once if none ran in the last interval; the monitor keeps
    /// refreshing for as long as any receiver lives.
    pub fn watch(&self) -> watch::Receiver<Option<UsageReport>> {
        let receiver = self.shared.latest.subscribe();
        self.shared.follower.notify_one();
        receiver
    }
}

/// Start a monitor over `source` on the current tokio runtime.
pub fn monitor_usage(source: impl UsageSource, options: MonitorOptions) -> UsageFeed {
    let shared = Arc::new(Shared {
        latest: watch::channel(None).0,
        follower: Notify::new(),
    });
    let task = tokio::spawn(run(source, Arc::clone(&shared), options));
    UsageFeed {
        shared,
        _task: Arc::new(AbortOnDrop(task)),
    }
}

async fn run(source: impl UsageSource, shared: Arc<Shared>, options: MonitorOptions) {
    let latest = &shared.latest;
    let mut last_probe: Option<Instant> = None;
    // The last refresh that succeeded, for a failed one to fall back on.
    let mut last_good: Option<UsageReport> = None;
    loop {
        // A permit left by an earlier follower only makes this look again.
        while latest.receiver_count() == 0 {
            shared.follower.notified().await;
        }
        if let Some(last) = last_probe {
            tokio::select! {
                () = tokio::time::sleep_until(last + options.interval) => {}
                // Everyone left before it was due: wait for a follower.
                () = latest.closed() => continue,
            }
        }
        last_probe = Some(Instant::now());
        let probed = source.probe().await;
        let report = match probed {
            Ok(usage) => {
                let report = UsageReport {
                    usage,
                    checked_at_ms: (options.now_ms)(),
                    stale: false,
                };
                last_good = Some(report.clone());
                report
            }
            Err(reason) => {
                tracing::warn!(%reason, "reading the plan usage failed");
                match &last_good {
                    Some(good) => UsageReport {
                        stale: true,
                        ..good.clone()
                    },
                    None => UsageReport {
                        usage: PlanUsage::unavailable(),
                        checked_at_ms: (options.now_ms)(),
                        stale: false,
                    },
                }
            }
        };
        latest.send_if_modified(|current| {
            let changed = current.as_ref() != Some(&report);
            *current = Some(report);
            changed
        });
    }
}

/// The plan usage of the user's own `claude`: found again on every probe
/// (it may be installed, updated or removed while the daemon runs, and
/// its path set in the settings), asked in the home folder, as a thread in
/// no project would be.
#[derive(Debug)]
pub struct ClaudeUsage {
    /// The settings for Claude, as they now are.
    config: ConfigFeed,
    /// The newer-than-tested version last warned about, so the warning is
    /// logged once per version rather than on every probe.
    warned: Mutex<Option<Version>>,
}

impl ClaudeUsage {
    pub fn new(config: ConfigFeed) -> Self {
        Self {
            config,
            warned: Mutex::default(),
        }
    }

    /// What a probe's outcome means for the usage: not installed or too
    /// old is a definite "no usage"; any other failure is a failed refresh.
    fn settle(&self, probed: Result<UsageProbe, ProbeError>) -> Result<PlanUsage, String> {
        match probed {
            Ok(probe) => {
                if let VersionStatus::Newer {
                    version,
                    newest_tested,
                } = &probe.version
                {
                    let mut warned = self.warned.lock().unwrap_or_else(PoisonError::into_inner);
                    if warned.as_ref() != Some(version) {
                        tracing::warn!(
                            %version, %newest_tested,
                            "claude is newer than any version oneiric was tested with; its plan usage may be misread"
                        );
                        *warned = Some(version.clone());
                    }
                }
                Ok(PlanUsage::from_usage(&probe.usage))
            }
            Err(ProbeError::Spawn(SpawnError::Version(err @ VersionError::TooOld { .. }))) => {
                tracing::info!(%err, "no plan usage");
                Ok(PlanUsage::unavailable())
            }
            Err(err) => Err(err.to_string()),
        }
    }
}

impl UsageSource for ClaudeUsage {
    async fn probe(&self) -> Result<PlanUsage, String> {
        let explicit = self.config.borrow().path.clone();
        let claude = match Claude::find(explicit.as_deref()) {
            Ok(claude) => claude,
            Err(err) => {
                // Not installed, or only as a launcher that cannot be run.
                tracing::debug!(%err, "no plan usage");
                return Ok(PlanUsage::unavailable());
            }
        };
        let home: PathBuf = dirs::home_dir().ok_or("the home folder is not known")?;
        self.settle(probe_usage(&claude, &home).await)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::usage::{PlanWindow, WindowStatus};

    const MINUTE: Duration = Duration::from_secs(60);

    fn plan(percent: f32) -> PlanUsage {
        PlanUsage {
            available: true,
            plan: Some("Claude Pro".into()),
            windows: vec![PlanWindow {
                id: "five_hour".into(),
                label: "Session".into(),
                used_percent: percent,
                resets_at_ms: None,
                status: WindowStatus::Allowed,
            }],
        }
    }

    /// Answers from a script (then the last answer again), counting the
    /// probes, how many run at once, and taking `takes` each.
    #[derive(Clone, Default)]
    struct Fake {
        answers: Arc<Mutex<VecDeque<Result<PlanUsage, String>>>>,
        probes: Arc<AtomicUsize>,
        running: Arc<AtomicUsize>,
        most_at_once: Arc<AtomicUsize>,
        takes: Duration,
    }

    impl Fake {
        fn answering(answers: impl IntoIterator<Item = Result<PlanUsage, String>>) -> Self {
            Self {
                answers: Arc::new(Mutex::new(answers.into_iter().collect())),
                ..Self::default()
            }
        }

        fn probes(&self) -> usize {
            self.probes.load(Ordering::SeqCst)
        }
    }

    impl UsageSource for Fake {
        async fn probe(&self) -> Result<PlanUsage, String> {
            self.probes.fetch_add(1, Ordering::SeqCst);
            let now = self.running.fetch_add(1, Ordering::SeqCst) + 1;
            self.most_at_once.fetch_max(now, Ordering::SeqCst);
            tokio::time::sleep(self.takes).await;
            self.running.fetch_sub(1, Ordering::SeqCst);
            let mut answers = self.answers.lock().unwrap();
            if answers.len() > 1 {
                answers.pop_front().unwrap()
            } else {
                answers.front().cloned().unwrap()
            }
        }
    }

    /// A clock that reads tokio's (paused) time: 1 000 000 ms at the start.
    fn now_ms() -> u64 {
        thread_local! {
            static START: Instant = Instant::now();
        }
        START.with(|start| 1_000_000 + start.elapsed().as_millis() as u64)
    }

    fn options() -> MonitorOptions {
        MonitorOptions {
            interval: REFRESH_INTERVAL,
            now_ms,
        }
    }

    /// Let the monitor's task run until it waits on time.
    async fn settle() {
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
    }

    async fn next(receiver: &mut watch::Receiver<Option<UsageReport>>) -> UsageReport {
        receiver.changed().await.unwrap();
        receiver.borrow_and_update().clone().unwrap()
    }

    #[tokio::test(start_paused = true)]
    async fn nothing_is_probed_while_nobody_follows() {
        now_ms();
        let fake = Fake::answering([Ok(plan(1.))]);
        let feed = monitor_usage(fake.clone(), options());
        tokio::time::sleep(60 * MINUTE).await;
        assert_eq!(fake.probes(), 0);
        drop(feed);
    }

    #[tokio::test(start_paused = true)]
    async fn the_first_follower_starts_a_probe() {
        now_ms();
        let fake = Fake::answering([Ok(plan(38.))]);
        let feed = monitor_usage(fake.clone(), options());
        tokio::time::sleep(MINUTE).await;
        let mut usage = feed.watch();
        assert_eq!(
            next(&mut usage).await,
            UsageReport {
                usage: plan(38.),
                checked_at_ms: 1_060_000,
                stale: false
            }
        );
        assert_eq!(fake.probes(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn followers_get_a_probe_every_five_minutes() {
        now_ms();
        let fake = Fake::answering([Ok(plan(1.)), Ok(plan(2.)), Ok(plan(3.))]);
        let feed = monitor_usage(fake.clone(), options());
        let mut usage = feed.watch();
        assert_eq!(next(&mut usage).await.usage, plan(1.));
        // A second follower changes nothing about the cadence.
        let _second = feed.watch();
        tokio::time::sleep(REFRESH_INTERVAL - Duration::from_secs(1)).await;
        settle().await;
        assert_eq!(fake.probes(), 1);
        tokio::time::sleep(Duration::from_secs(1)).await;
        let report = next(&mut usage).await;
        assert_eq!(report.usage, plan(2.));
        assert_eq!(report.checked_at_ms, 1_000_000 + 300_000);
        assert_eq!(next(&mut usage).await.usage, plan(3.));
        assert_eq!(fake.probes(), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn probing_stops_when_the_last_follower_leaves() {
        now_ms();
        let fake = Fake::answering([Ok(plan(1.)), Ok(plan(2.))]);
        let feed = monitor_usage(fake.clone(), options());
        let mut usage = feed.watch();
        next(&mut usage).await;
        drop(usage);
        tokio::time::sleep(60 * MINUTE).await;
        assert_eq!(fake.probes(), 1);
        // Back after a while: a probe at once, and the old value meanwhile.
        let mut usage = feed.watch();
        assert_eq!(usage.borrow().as_ref().unwrap().usage, plan(1.));
        assert_eq!(next(&mut usage).await.usage, plan(2.));
        assert_eq!(fake.probes(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_follower_back_within_the_interval_waits_for_it() {
        now_ms();
        let fake = Fake::answering([Ok(plan(1.)), Ok(plan(2.))]);
        let feed = monitor_usage(fake.clone(), options());
        let mut usage = feed.watch();
        next(&mut usage).await;
        drop(usage);
        tokio::time::sleep(MINUTE).await;
        let mut usage = feed.watch();
        settle().await;
        assert_eq!(fake.probes(), 1);
        assert_eq!(next(&mut usage).await.checked_at_ms, 1_300_000);
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_probe_keeps_the_last_usage_as_stale() {
        now_ms();
        let fake = Fake::answering([Ok(plan(40.)), Err("claude exited".into())]);
        let feed = monitor_usage(fake.clone(), options());
        let mut usage = feed.watch();
        next(&mut usage).await;
        assert_eq!(
            next(&mut usage).await,
            UsageReport {
                usage: plan(40.),
                checked_at_ms: 1_000_000,
                stale: true
            }
        );
    }

    #[tokio::test(start_paused = true)]
    async fn with_no_probe_ever_succeeding_nothing_is_available() {
        now_ms();
        let fake = Fake::answering([Err("claude exited".into())]);
        let feed = monitor_usage(fake.clone(), options());
        let mut usage = feed.watch();
        assert_eq!(
            next(&mut usage).await,
            UsageReport {
                usage: PlanUsage::unavailable(),
                checked_at_ms: 1_000_000,
                stale: false
            }
        );
    }

    #[tokio::test(start_paused = true)]
    async fn probes_never_overlap() {
        now_ms();
        // Each probe takes longer than the interval.
        let fake = Fake {
            takes: 2 * REFRESH_INTERVAL,
            ..Fake::answering([Ok(plan(1.))])
        };
        let feed = monitor_usage(fake.clone(), options());
        let _usage = feed.watch();
        let _again = feed.watch();
        tokio::time::sleep(30 * MINUTE).await;
        assert!(fake.probes() >= 2, "{}", fake.probes());
        assert_eq!(fake.most_at_once.load(Ordering::SeqCst), 1);
    }

    fn probed(version: VersionStatus) -> Result<UsageProbe, ProbeError> {
        let initialized = crate::control::Initialized::decode(serde_json::json!({})).unwrap();
        let usage = crate::control::Usage::decode(crate::control::tests::usage_answer()).unwrap();
        Ok(UsageProbe {
            version,
            initialized,
            usage,
        })
    }

    #[test]
    fn a_probe_that_answers_gives_the_plan_usage() {
        let claude = ClaudeUsage::new(crate::fixed_config(crate::ClaudeConfig::default()));
        let usage = claude
            .settle(probed(VersionStatus::Tested(Version::new(2, 1, 352))))
            .unwrap();
        assert!(usage.available);
        assert_eq!(usage.plan.as_deref(), Some("Claude Pro"));
        assert_eq!(usage.windows[0].label, "Session");
        assert_eq!(*claude.warned.lock().unwrap(), None);
    }

    #[test]
    fn a_newer_claude_still_answers_and_is_warned_about_once() {
        let claude = ClaudeUsage::new(crate::fixed_config(crate::ClaudeConfig::default()));
        let newer = VersionStatus::Newer {
            version: Version::new(2, 2, 0),
            newest_tested: crate::NEWEST_TESTED,
        };
        assert!(claude.settle(probed(newer)).unwrap().available);
        assert_eq!(*claude.warned.lock().unwrap(), Some(Version::new(2, 2, 0)));
    }

    #[test]
    fn a_claude_too_old_has_no_usage() {
        let too_old = ProbeError::Spawn(SpawnError::Version(VersionError::TooOld {
            version: Version::new(2, 0, 0),
            oldest_tested: crate::OLDEST_TESTED,
        }));
        assert_eq!(
            ClaudeUsage::new(crate::fixed_config(crate::ClaudeConfig::default()))
                .settle(Err(too_old)),
            Ok(PlanUsage::unavailable())
        );
    }

    #[test]
    fn any_other_failure_is_a_failed_refresh() {
        let failures = [
            ProbeError::Spawn(SpawnError::Start("access denied".into())),
            ProbeError::Spawn(SpawnError::Version(VersionError::TimedOut {
                after: Duration::from_secs(15),
            })),
        ];
        for failure in failures {
            let reason = failure.to_string();
            assert_eq!(
                ClaudeUsage::new(crate::fixed_config(crate::ClaudeConfig::default()))
                    .settle(Err(failure)),
                Err(reason)
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_monitor_stops_with_its_last_feed() {
        let fake = Fake::answering([Ok(plan(1.))]);
        let feed = monitor_usage(fake.clone(), options());
        let usage = feed.watch();
        let task = Arc::clone(&feed._task);
        drop(feed);
        settle().await;
        assert!(Arc::strong_count(&task) == 1);
        drop(task);
        settle().await;
        // The sender went with the task.
        assert!(usage.has_changed().is_err());
    }
}
