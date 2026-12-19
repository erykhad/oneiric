//! Checking how the user's own `claude` is set up: where it is and how it
//! was found, its version against the tested range, and what it says
//! about its sign-in (ADR 0008). The daemon sends the result to clients
//! as data; they only word it.
//!
//! [`check_claude`] does one check, start to finish: find `claude` (the
//! settings' path, else `PATH`, else `~/.local/bin`), read its version and,
//! if it is one the adapter runs, start it with no prompt and send
//! `initialize`, whose `account` says which plan or platform it uses. No
//! model request is made, and nothing about the account is read from
//! Claude's files: what `claude` answers is all there is.
//!
//! [`monitor_status`] keeps the latest check for whoever follows it
//! ([`StatusFeed`]): it checks when the first follower arrives and no check
//! has run for the settings in effect, when the settings change while
//! someone follows, and when asked ([`StatusFeed::check_again`]); never
//! twice at once, and never on a timer: what it reports changes when the
//! user installs, updates or signs in to `claude`, and they ask again then.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::{Notify, watch};

use crate::binary::{Claude, FindError, FoundBy, VersionError, VersionStatus};
use crate::config::{ClaudeConfig, ConfigFeed};
use crate::control::{Account, Initialized, ModelInfo};
use crate::monitor::{AbortOnDrop, system_now_ms};
use crate::probe::{ProbeError, probe_account};

/// How the user's `claude` is set up, as one check found it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaudeStatus {
    pub program: Program,
    pub sign_in: SignIn,
    /// The models it offers, as `initialize` lists them; empty when it was
    /// not asked.
    pub models: Vec<ModelInfo>,
}

/// The `claude` program, or why there is none to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Program {
    /// None could be found. `explicit` is the path the settings named, if
    /// they named one.
    Missing {
        error: FindError,
        explicit: Option<PathBuf>,
    },
    /// Found at `path`; `version` is how it compares with the tested range,
    /// or why it could not be read.
    Found {
        path: PathBuf,
        found_by: FoundBy,
        version: Result<VersionStatus, VersionError>,
    },
}

/// What `claude` said about its sign-in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignIn {
    /// Not asked: no `claude` to ask, or one too old to run.
    Unknown,
    /// Signed in to a plan, as `claude` names it (`Claude Pro`).
    Plan(String),
    /// Using a cloud platform or gateway rather than a plan: its id as
    /// `claude` sends it (`bedrock`).
    Platform(String),
    /// Neither a plan nor a platform: it may not be signed in.
    NoPlan,
    /// Asking failed, and why.
    Failed(String),
}

impl SignIn {
    /// What `initialize`'s `account` says: a platform other than Anthropic's
    /// own first, then a plan, else nothing to show.
    pub fn from_account(account: Option<&Account>) -> Self {
        let Some(account) = account else {
            return Self::NoPlan;
        };
        let given = |value: &Option<String>| {
            value
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        if let Some(platform) =
            given(&account.api_provider).filter(|provider| provider != FIRST_PARTY)
        {
            return Self::Platform(platform);
        }
        match given(&account.subscription_type) {
            Some(plan) => Self::Plan(plan),
            None => Self::NoPlan,
        }
    }
}

/// `apiProvider` for Anthropic's own API, which a plan uses.
const FIRST_PARTY: &str = "firstParty";

/// What people call a platform `claude` names by id (`bedrock`); the id
/// itself for one this adapter does not know.
pub fn platform_label(id: &str) -> String {
    match id {
        "bedrock" => "Amazon Bedrock",
        "vertex" => "Google Vertex AI",
        "foundry" => "Microsoft Foundry",
        "gateway" => "an LLM gateway",
        other => other,
    }
    .to_owned()
}

/// Check the user's `claude` as `config` sets it up, start to finish. The
/// `claude` started to ask it is stopped whatever happens.
pub async fn check_claude(config: &ClaudeConfig) -> ClaudeStatus {
    let explicit = config.path.as_deref();
    let claude = match Claude::find(explicit) {
        Ok(claude) => claude,
        Err(error) => return missing(error, explicit),
    };
    let version = claude.check_version().await;
    let asked = match (&version, dirs::home_dir()) {
        (Ok(version), Some(home)) => answered(probe_account(&claude, version.clone(), &home).await),
        (Ok(_), None) => {
            Answer::without_models(SignIn::Failed("the home folder is not known".into()))
        }
        // Not asked: its version is one the adapter does not run.
        (Err(_), _) => Answer::without_models(SignIn::Unknown),
    };
    found(&claude, version, asked)
}

fn missing(error: FindError, explicit: Option<&Path>) -> ClaudeStatus {
    ClaudeStatus {
        program: Program::Missing {
            error,
            explicit: explicit.map(Path::to_owned),
        },
        sign_in: SignIn::Unknown,
        models: Vec::new(),
    }
}

/// What `claude` said when asked about its account: its sign-in, and the
/// models it offers (none when it was not asked, or asking failed).
struct Answer {
    sign_in: SignIn,
    models: Vec<ModelInfo>,
}

impl Answer {
    fn without_models(sign_in: SignIn) -> Self {
        Self {
            sign_in,
            models: Vec::new(),
        }
    }
}

/// What asking `claude` about its account gave.
fn answered(asked: Result<Initialized, ProbeError>) -> Answer {
    match asked {
        Ok(initialized) => Answer {
            sign_in: SignIn::from_account(initialized.account.as_ref()),
            models: initialized.model_list(),
        },
        Err(ProbeError::Control { error, stderr }) => {
            Answer::without_models(SignIn::Failed(match stderr.last() {
                Some(last) => format!("{error}: {last}"),
                None => error.to_string(),
            }))
        }
        Err(err) => Answer::without_models(SignIn::Failed(err.to_string())),
    }
}

/// What a found `claude` amounts to.
fn found(
    claude: &Claude,
    version: Result<VersionStatus, VersionError>,
    Answer { sign_in, models }: Answer,
) -> ClaudeStatus {
    ClaudeStatus {
        program: Program::Found {
            path: claude.program().to_owned(),
            found_by: claude.found_by(),
            version,
        },
        sign_in,
        models,
    }
}

/// Where a status comes from: in the daemon, [`ClaudeChecker`]
/// ([`check_claude`]); in tests, a fake.
pub trait StatusSource: Send + Sync + 'static {
    fn check(&self, config: &ClaudeConfig) -> impl Future<Output = ClaudeStatus> + Send;
}

/// The real check: [`check_claude`].
#[derive(Debug, Clone, Copy, Default)]
pub struct ClaudeChecker;

impl StatusSource for ClaudeChecker {
    async fn check(&self, config: &ClaudeConfig) -> ClaudeStatus {
        check_claude(config).await
    }
}

/// The status as last checked.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StatusReport {
    /// What the last check found; `None` until one has ended.
    pub status: Option<ClaudeStatus>,
    /// A check is running.
    pub checking: bool,
    /// When the last check ended, in milliseconds since the Unix epoch.
    pub checked_at_ms: Option<u64>,
}

/// Follows a running status monitor. Clones follow the same one; it stops
/// once every clone is dropped.
#[derive(Clone)]
pub struct StatusFeed {
    shared: Arc<Shared>,
    _task: Arc<AbortOnDrop>,
}

struct Shared {
    latest: watch::Sender<StatusReport>,
    /// The settings in effect, and the path the last check ran with (the
    /// one setting a check depends on): a follower that arrives when the
    /// path differs starts a check.
    config: ConfigFeed,
    checked_path: Mutex<Option<Option<PathBuf>>>,
    /// Woken when a follower arrives or a check is asked for.
    wake: Notify,
    /// A check was asked for.
    asked: AtomicBool,
}

impl StatusFeed {
    /// Follow the status: the receiver holds the latest report and sees
    /// every change. A check starts if none has run for the settings in
    /// effect.
    pub fn watch(&self) -> watch::Receiver<StatusReport> {
        // This follower starts a check (none has run for the settings in
        // effect): say it runs, rather than show what no longer holds.
        let stale = {
            let checked = self
                .shared
                .checked_path
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            checked.as_ref() != Some(&self.shared.config.borrow().path)
        };
        if stale {
            self.shared.latest.send_if_modified(|report| {
                let changed = !report.checking;
                report.checking = true;
                changed
            });
        }
        let receiver = self.shared.latest.subscribe();
        self.shared.wake.notify_one();
        receiver
    }

    /// Check again (after the user installed, updated or signed in to
    /// `claude`), once the check running, if any, has ended.
    pub fn check_again(&self) {
        self.shared.asked.store(true, Ordering::SeqCst);
        self.shared.wake.notify_one();
    }
}

/// How a status monitor runs.
#[derive(Debug, Clone, Copy)]
pub struct StatusOptions {
    /// The wall clock, in milliseconds since the Unix epoch.
    pub now_ms: fn() -> u64,
}

impl Default for StatusOptions {
    fn default() -> Self {
        Self {
            now_ms: system_now_ms,
        }
    }
}

/// Start a status monitor over `source`, checking `claude` as `config`
/// sets it up, on the current tokio runtime.
pub fn monitor_status(
    source: impl StatusSource,
    config: ConfigFeed,
    options: StatusOptions,
) -> StatusFeed {
    let shared = Arc::new(Shared {
        latest: watch::channel(StatusReport::default()).0,
        config: config.clone(),
        checked_path: Mutex::default(),
        wake: Notify::new(),
        asked: AtomicBool::new(false),
    });
    let task = tokio::spawn(run(source, config, Arc::clone(&shared), options));
    StatusFeed {
        shared,
        _task: Arc::new(AbortOnDrop(task)),
    }
}

async fn run(
    source: impl StatusSource,
    mut config: ConfigFeed,
    shared: Arc<Shared>,
    options: StatusOptions,
) {
    let mut config_open = true;
    loop {
        tokio::select! {
            () = shared.wake.notified() => {}
            changed = config.changed(), if config_open => {
                // Settings no longer followed: keep the last ones.
                config_open = changed.is_ok();
            }
        }
        let current = config.borrow_and_update().clone();
        let asked = shared.asked.swap(false, Ordering::SeqCst);
        let followed = shared.latest.receiver_count() > 0;
        let stale = shared
            .checked_path
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            != Some(&current.path);
        if !(asked || followed && stale) {
            // A follower that said a check would run left before it began.
            shared
                .latest
                .send_if_modified(|report| std::mem::replace(&mut report.checking, false));
            continue;
        }
        shared.latest.send_modify(|report| report.checking = true);
        let status = source.check(&current).await;
        *shared
            .checked_path
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(current.path);
        let checked_at_ms = (options.now_ms)();
        shared.latest.send_modify(|report| {
            *report = StatusReport {
                status: Some(status),
                checking: false,
                checked_at_ms: Some(checked_at_ms),
            };
        });
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::time::Duration;

    use semver::Version;

    use super::*;
    use crate::config::fixed_config;
    use crate::replay;
    use crate::session::Session;

    fn account(plan: Option<&str>, provider: Option<&str>) -> Account {
        Account {
            subscription_type: plan.map(str::to_owned),
            api_provider: provider.map(str::to_owned),
        }
    }

    #[test]
    fn a_plan_is_what_claude_names_it() {
        assert_eq!(
            SignIn::from_account(Some(&account(Some("Claude Pro"), Some("firstParty")))),
            SignIn::Plan("Claude Pro".into())
        );
    }

    #[test]
    fn a_platform_outranks_the_plan() {
        assert_eq!(
            SignIn::from_account(Some(&account(None, Some("bedrock")))),
            SignIn::Platform("bedrock".into())
        );
        assert_eq!(
            SignIn::from_account(Some(&account(Some("Claude Max"), Some("vertex")))),
            SignIn::Platform("vertex".into())
        );
        assert_eq!(platform_label("bedrock"), "Amazon Bedrock");
        assert_eq!(platform_label("something-new"), "something-new");
    }

    #[test]
    fn no_plan_and_no_platform_may_mean_signed_out() {
        assert_eq!(SignIn::from_account(None), SignIn::NoPlan);
        assert_eq!(
            SignIn::from_account(Some(&account(Some(" "), Some("firstParty")))),
            SignIn::NoPlan
        );
        assert_eq!(
            SignIn::from_account(Some(&account(None, None))),
            SignIn::NoPlan
        );
    }

    fn claude_at(found_by: FoundBy) -> Claude {
        crate::binary::claude_for_tests(PathBuf::from("C:/bin/claude.exe"), found_by)
    }

    #[test]
    fn a_claude_too_old_to_run_is_not_asked() {
        let too_old = VersionError::TooOld {
            version: Version::new(2, 0, 1),
            oldest_tested: crate::OLDEST_TESTED,
        };
        let status = found(
            &claude_at(FoundBy::Path),
            Err(too_old.clone()),
            Answer::without_models(SignIn::Unknown),
        );
        assert_eq!(status.sign_in, SignIn::Unknown);
        assert!(matches!(
            status.program,
            Program::Found { found_by: FoundBy::Path, version: Err(ref err), .. } if *err == too_old
        ));
    }

    #[test]
    fn a_failed_ask_says_why_with_claudes_last_words() {
        let asked = Err(ProbeError::Control {
            error: crate::ControlError::Closed {
                subtype: "initialize".into(),
            },
            stderr: vec!["first".into(), "Invalid API key".into()],
        });
        let status = found(
            &claude_at(FoundBy::InstallFolder),
            Ok(VersionStatus::Tested(crate::OLDEST_TESTED)),
            answered(asked),
        );
        let SignIn::Failed(reason) = status.sign_in else {
            panic!("expected a failure, got {:?}", status.sign_in);
        };
        assert!(reason.ends_with(": Invalid API key"), "{reason}");
    }

    #[tokio::test]
    async fn the_recorded_initialize_reports_the_plan() {
        // The first process of plain-turn.jsonl, up to its first message.
        let steps: Vec<_> = replay::load("2.1.352", "plain-turn", 0)
            .into_iter()
            .take_while(|step| !matches!(step, replay::Step::In(line) if line["type"] == "user"))
            .collect();
        let (transport, player) = replay::play(steps);
        let session = Session::over(transport);
        let initialized = session.initialize().await.unwrap();
        session.shutdown().await.unwrap();
        player.await.unwrap();
        let status = found(
            &claude_at(FoundBy::Explicit),
            Ok(VersionStatus::Tested(crate::OLDEST_TESTED)),
            answered(Ok(initialized)),
        );
        assert_eq!(status.sign_in, SignIn::Plan("Claude Pro".into()));
        let models: Vec<&str> = status.models.iter().map(|m| m.value.as_str()).collect();
        assert_eq!(models, ["default", "opus", "fable", "sonnet", "haiku"]);
    }

    #[test]
    fn a_missing_claude_names_the_path_the_settings_gave() {
        let path = PathBuf::from("D:/tools/claude.exe");
        let status = missing(FindError::NotInstalled, Some(&path));
        assert_eq!(
            status.program,
            Program::Missing {
                error: FindError::NotInstalled,
                explicit: Some(path),
            }
        );
        assert_eq!(status.sign_in, SignIn::Unknown);
    }

    /// Answers each check with the next status (the last again once they
    /// run out), counting the checks and keeping the settings each ran
    /// with; a check takes `delay`.
    #[derive(Clone)]
    struct FakeSource {
        answers: Arc<Mutex<VecDeque<ClaudeStatus>>>,
        configs: Arc<Mutex<Vec<ClaudeConfig>>>,
        delay: Duration,
    }

    impl FakeSource {
        fn new(answers: impl IntoIterator<Item = ClaudeStatus>, delay: Duration) -> Self {
            Self {
                answers: Arc::new(Mutex::new(answers.into_iter().collect())),
                configs: Arc::default(),
                delay,
            }
        }

        fn configs(&self) -> Vec<ClaudeConfig> {
            self.configs.lock().unwrap().clone()
        }
    }

    impl StatusSource for FakeSource {
        async fn check(&self, config: &ClaudeConfig) -> ClaudeStatus {
            self.configs.lock().unwrap().push(config.clone());
            tokio::time::sleep(self.delay).await;
            let mut answers = self.answers.lock().unwrap();
            if answers.len() > 1 {
                answers.pop_front().unwrap()
            } else {
                answers.front().cloned().unwrap()
            }
        }
    }

    fn plan(name: &str) -> ClaudeStatus {
        ClaudeStatus {
            program: Program::Missing {
                error: FindError::NotInstalled,
                explicit: None,
            },
            sign_in: SignIn::Plan(name.into()),
            models: Vec::new(),
        }
    }

    fn options() -> StatusOptions {
        StatusOptions { now_ms: || 7 }
    }

    /// The next report that has ended a check.
    async fn checked(receiver: &mut watch::Receiver<StatusReport>) -> StatusReport {
        tokio::time::timeout(
            Duration::from_secs(10),
            receiver.wait_for(|report| !report.checking && report.status.is_some()),
        )
        .await
        .unwrap()
        .unwrap()
        .clone()
    }

    #[tokio::test]
    async fn nothing_is_checked_before_someone_follows() {
        let source = FakeSource::new([plan("Pro")], Duration::ZERO);
        let feed = monitor_status(
            source.clone(),
            fixed_config(ClaudeConfig::default()),
            options(),
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(source.configs().is_empty());
        let mut receiver = feed.watch();
        // The first follower hears at once that a check runs.
        assert!(receiver.borrow_and_update().checking);
        let report = checked(&mut receiver).await;
        assert_eq!(report.status, Some(plan("Pro")));
        assert_eq!(report.checked_at_ms, Some(7));
        assert_eq!(source.configs().len(), 1);
    }

    #[tokio::test]
    async fn a_second_follower_gets_the_last_check() {
        let source = FakeSource::new([plan("Pro"), plan("Max")], Duration::ZERO);
        let feed = monitor_status(
            source.clone(),
            fixed_config(ClaudeConfig::default()),
            options(),
        );
        let mut first = feed.watch();
        checked(&mut first).await;
        let second = feed.watch();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(second.borrow().status, Some(plan("Pro")));
        assert_eq!(source.configs().len(), 1);
    }

    #[tokio::test]
    async fn checking_again_says_so_then_reports_the_new_status() {
        let source = FakeSource::new([plan("Pro"), plan("Max")], Duration::from_millis(100));
        let feed = monitor_status(
            source.clone(),
            fixed_config(ClaudeConfig::default()),
            options(),
        );
        let mut receiver = feed.watch();
        checked(&mut receiver).await;
        receiver.borrow_and_update();
        feed.check_again();
        let checking = tokio::time::timeout(
            Duration::from_secs(10),
            receiver.wait_for(|report| report.checking),
        )
        .await
        .unwrap()
        .unwrap()
        .clone();
        // While it runs, the last check's result stays.
        assert_eq!(checking.status, Some(plan("Pro")));
        assert_eq!(checked(&mut receiver).await.status, Some(plan("Max")));
        assert_eq!(source.configs().len(), 2);
    }

    #[tokio::test]
    async fn a_new_path_is_checked_while_followed_and_only_then() {
        let source = FakeSource::new([plan("Pro")], Duration::ZERO);
        let (settings, config) = watch::channel(ClaudeConfig::default());
        let feed = monitor_status(source.clone(), config, options());
        let mut receiver = feed.watch();
        checked(&mut receiver).await;
        let set = ClaudeConfig {
            path: Some(PathBuf::from("D:/tools/claude.exe")),
            ..ClaudeConfig::default()
        };
        settings.send(set.clone()).unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            while source.configs().len() < 2 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(source.configs()[1], set);

        // A new model or mode is no new check: they do not change the setup.
        settings
            .send(ClaudeConfig {
                model: Some("opus".into()),
                ..set.clone()
            })
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(source.configs().len(), 2);

        // Nobody follows: a change waits for the next follower, who hears
        // at once that a check runs rather than the last path's result.
        drop(receiver);
        settings.send(ClaudeConfig::default()).unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(source.configs().len(), 2);
        let receiver = feed.watch();
        assert!(receiver.borrow().checking);
        tokio::time::timeout(Duration::from_secs(10), async {
            while source.configs().len() < 3 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(source.configs()[2], ClaudeConfig::default());
        drop(receiver);
    }

    #[tokio::test]
    async fn a_follower_gone_before_the_check_leaves_no_check_said_to_run() {
        let source = FakeSource::new([plan("Pro")], Duration::ZERO);
        let feed = monitor_status(
            source.clone(),
            fixed_config(ClaudeConfig::default()),
            options(),
        );
        drop(feed.watch());
        let mut report = feed.shared.latest.subscribe();
        // Either the check ran before the follower left, or none did; in
        // neither case is one said to run.
        tokio::time::timeout(
            Duration::from_secs(10),
            report.wait_for(|report| !report.checking),
        )
        .await
        .unwrap()
        .unwrap();
    }
}
