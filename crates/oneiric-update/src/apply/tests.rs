//! The apply state machine against a fake host: no real processes, a fake
//! clock, a real install root and a real SQLite store on disk.
//!
//! `recover`'s tests (in `recover/tests.rs`) share the fake host and the
//! [`Fixture`]; what they use is `pub(super)`.

use std::collections::HashMap;
use std::time::Instant;

use oneiric_core::{Event, ThreadId, Timestamp};
use oneiric_install::custody::{RealTime, Wait};
use oneiric_install::trial::{COMMIT_FILE, READY_FILE};
use oneiric_store::Store;

use super::*;
use crate::journal::{last_update, pending};
use crate::layout::testing::install_fake_version;

/// How a fake daemon started from a given version behaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Behaviour {
    /// Migrates (writes to the database), then reports ready.
    Ready,
    /// Reports ready after this long.
    ReadyAfter(Duration),
    /// Writes to the database, then exits without reporting ready.
    ExitsEarly,
    /// Never reports ready and never exits.
    Hangs,
    /// Writes a ready file naming some other PID.
    ReadyWithWrongPid,
    /// Cannot be started at all.
    FailsToSpawn,
}

#[derive(Debug)]
pub(super) struct FakeChild {
    pid: u32,
}

#[derive(Debug)]
struct Spawned {
    pid: u32,
    program: PathBuf,
    launch: DaemonLaunch,
    exited: bool,
    ready_at: Option<Duration>,
    /// A live trial holds the database lock, as the real daemon does.
    lock: Option<DbLock>,
}

pub(super) struct FakeHost {
    start: Instant,
    pub(super) elapsed: Duration,
    behaviours: HashMap<PathBuf, Behaviour>,
    /// What `wait_for_exit` answers for each foreign PID.
    pub(super) foreign_exits: HashMap<u32, bool>,
    /// How long one that exits takes to.
    exit_takes: Duration,
    spawned: Vec<Spawned>,
    killed: Vec<u32>,
    detached: Vec<u32>,
    next_pid: u32,
    /// What `available_space` answers; `None` means unknown. Every
    /// directory is on one volume unless `snapshots_volume` is set.
    free_space: Option<u64>,
    /// If set, `snapshots\` is on a volume of its own with this much free.
    snapshots_volume: Option<u64>,
    /// Runs right after a trial has started (and, if it does, reported
    /// ready): a way to break something at that moment.
    on_trial: Option<Box<dyn FnMut()>>,
    /// If set, the phase in this pending record whenever a daemon starts.
    watch_pending: Option<PathBuf>,
    phases_at_spawn: Vec<Option<Phase>>,
    /// `wait_for_exit` fails (cannot open the process, for example).
    wait_fails: bool,
    /// Runs at every sleep: a way to change things while the updater
    /// waits (for the database lock, say).
    pub(super) on_sleep: Option<Box<dyn FnMut()>>,
    /// What `state_footprint` answers; `None` measures the real file.
    pub(super) footprint: Option<u64>,
}

impl FakeHost {
    fn new() -> Self {
        Self {
            start: Instant::now(),
            elapsed: Duration::ZERO,
            behaviours: HashMap::new(),
            foreign_exits: HashMap::new(),
            exit_takes: Duration::ZERO,
            spawned: Vec::new(),
            killed: Vec::new(),
            detached: Vec::new(),
            next_pid: 1000,
            free_space: None,
            snapshots_volume: None,
            on_trial: None,
            watch_pending: None,
            phases_at_spawn: Vec::new(),
            wait_fails: false,
            on_sleep: None,
            footprint: None,
        }
    }

    fn daemon(&mut self, root: &InstallRoot, version: &Version, behaviour: Behaviour) {
        self.behaviours
            .insert(root.program(version, DAEMON), behaviour);
    }

    fn write_ready(dir: &Path, pid: u32) {
        let ready = Ready {
            pid,
            listen: "127.0.0.1:7878".into(),
        };
        std::fs::write(dir.join(READY_FILE), serde_json::to_vec(&ready).unwrap()).unwrap();
    }

    fn spawned_programs(&self) -> Vec<(PathBuf, bool)> {
        self.spawned
            .iter()
            .map(|s| (s.program.clone(), s.launch.trial.is_some()))
            .collect()
    }
}

impl Host for FakeHost {
    type Child = FakeChild;

    fn wait_for_exit(&mut self, pid: u32, timeout: Duration) -> io::Result<bool> {
        if self.wait_fails {
            return Err(io::Error::other("access denied"));
        }
        let exits = self.foreign_exits.get(&pid).copied().unwrap_or(true);
        if !exits || self.exit_takes > timeout {
            self.elapsed += timeout;
            return Ok(false);
        }
        self.elapsed += self.exit_takes;
        // A daemon this host started (the old version, started again after
        // a rollback) exits when the update it asked for waits for it, and
        // lets go of the state.
        for s in &mut self.spawned {
            if s.pid == pid {
                s.exited = true;
                s.lock = None;
            }
        }
        Ok(true)
    }

    fn spawn_daemon(&mut self, program: &Path, launch: &DaemonLaunch) -> io::Result<FakeChild> {
        let behaviour = self
            .behaviours
            .get(program)
            .copied()
            .unwrap_or(Behaviour::Ready);
        if let Some(path) = &self.watch_pending {
            let phase = std::fs::read(path).ok().map(|bytes| {
                serde_json::from_slice::<UpdateRecord>(&bytes)
                    .unwrap()
                    .phase
            });
            self.phases_at_spawn.push(phase);
        }
        if behaviour == Behaviour::FailsToSpawn {
            return Err(io::Error::other("not a valid executable"));
        }
        self.next_pid += 1;
        let pid = self.next_pid;
        let trial = launch.trial.as_ref().map(|trial| trial.dir.clone());
        let mut spawned = Spawned {
            pid,
            program: program.to_owned(),
            launch: launch.clone(),
            exited: false,
            ready_at: None,
            lock: None,
        };
        // The real daemon's admission decides whether it starts at all, and
        // a daemon that starts holds the lock until it exits.
        let role = match &launch.trial {
            Some(trial) => Role::Trial {
                update_id: &trial.update_id,
                run: &trial.run,
            },
            None => Role::Daemon,
        };
        match custody::admit(&launch.state_db(), role, self) {
            Ok(lock) => spawned.lock = Some(lock),
            Err(_) => {
                spawned.exited = true;
                self.spawned.push(spawned);
                return Ok(FakeChild { pid });
            }
        }
        if trial.is_some() && matches!(behaviour, Behaviour::Ready | Behaviour::ExitsEarly) {
            // A trial migrates first: the database changes either way.
            let mut store = Store::open(&launch.state_db()).unwrap();
            store
                .append(Timestamp::from_millis(9), &[created(99)])
                .unwrap();
        }
        if behaviour == Behaviour::ExitsEarly {
            spawned.lock = None;
        }
        if let Some(dir) = &trial {
            match behaviour {
                Behaviour::Ready => Self::write_ready(dir, pid),
                Behaviour::ReadyAfter(after) => spawned.ready_at = Some(self.elapsed + after),
                Behaviour::ReadyWithWrongPid => Self::write_ready(dir, pid + 7),
                Behaviour::ExitsEarly => spawned.exited = true,
                Behaviour::Hangs | Behaviour::FailsToSpawn => {}
            }
        }
        self.spawned.push(spawned);
        if trial.is_some()
            && let Some(hook) = self.on_trial.as_mut()
        {
            hook();
        }
        Ok(FakeChild { pid })
    }

    fn pid(&self, child: &FakeChild) -> u32 {
        child.pid
    }

    fn has_exited(&mut self, child: &mut FakeChild) -> io::Result<bool> {
        Ok(self.spawned.iter().any(|s| s.pid == child.pid && s.exited))
    }

    fn kill(&mut self, child: FakeChild) -> io::Result<()> {
        self.killed.push(child.pid);
        for s in &mut self.spawned {
            if s.pid == child.pid {
                s.exited = true;
                s.lock = None;
            }
        }
        Ok(())
    }

    fn detach(&mut self, child: FakeChild) {
        self.detached.push(child.pid);
    }

    fn available_space(&self, dir: &Path) -> io::Result<Option<FreeSpace>> {
        if let Some(free) = self.snapshots_volume
            && dir.ends_with("snapshots")
        {
            return Ok(Some(FreeSpace {
                bytes: free,
                volume: "D:\\".into(),
            }));
        }
        Ok(self.free_space.map(|bytes| FreeSpace {
            bytes,
            volume: "C:\\".into(),
        }))
    }

    fn state_footprint(&self, db: &Path) -> u64 {
        self.footprint
            .unwrap_or_else(|| oneiric_store::footprint(db))
    }
}

impl Wait for FakeHost {
    fn now(&self) -> Instant {
        self.start + self.elapsed
    }

    fn sleep(&mut self, duration: Duration) {
        if let Some(hook) = self.on_sleep.as_mut() {
            hook();
        }
        self.elapsed += duration;
        let now = self.elapsed;
        for s in &mut self.spawned {
            if let Some(at) = s.ready_at
                && at <= now
                && !s.exited
            {
                s.ready_at = None;
                let dir = &s.launch.trial.as_ref().unwrap().dir;
                Self::write_ready(dir, s.pid);
            }
        }
    }
}

impl Recovered {
    pub(super) fn finished(self) -> UpdateRecord {
        match self {
            Recovered::Finished(record) => *record,
            other => panic!("expected a finished update, got {other:?}"),
        }
    }
}

fn created(id: u64) -> Event {
    Event::ThreadCreated {
        thread_id: ThreadId::new(id),
        project_id: None,
        created_by: None,
        title: format!("thread {id}"),
        created_at: Timestamp::from_millis(1),
    }
}

pub(super) fn v(text: &str) -> Version {
    text.parse().unwrap()
}

const OLD_PID: u32 = 42;

pub(super) struct Fixture {
    _dir: tempfile::TempDir,
    pub(super) root: InstallRoot,
    pub(super) state_dir: PathBuf,
    pub(super) host: FakeHost,
}

impl Fixture {
    /// 0.1.0 is current and running with one event in its state; 0.2.0 is
    /// staged.
    pub(super) fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = InstallRoot::new(dir.path().join("root"));
        install_fake_version(&root, "0.1.0");
        root.activate(&v("0.1.0")).unwrap();
        install_fake_version(&root, "0.2.0");
        let state_dir = dir.path().join("state");
        std::fs::create_dir_all(&state_dir).unwrap();
        let mut store = Store::open(&state_dir.join("state.sqlite")).unwrap();
        store
            .append(Timestamp::from_millis(1), &[created(1)])
            .unwrap();
        Self {
            _dir: dir,
            root,
            state_dir,
            host: FakeHost::new(),
        }
    }

    fn request(&self) -> ApplyRequest {
        ApplyRequest {
            update_id: "u1".into(),
            to: v("0.2.0"),
            old_daemon_pid: Some(OLD_PID),
            state_dir: self.state_dir.clone(),
            config_dir: None,
            listen: None,
            exit_timeout: Duration::from_secs(30),
            ready_timeout: Some(Duration::from_secs(20)),
            report: None,
        }
    }

    fn apply(&mut self) -> Result<ApplyOutcome, ApplyError> {
        let request = self.request();
        apply(&self.root, &mut self.host, &request)
    }

    pub(super) fn events(&self) -> u64 {
        Store::open(&self.state_dir.join("state.sqlite"))
            .unwrap()
            .latest_seq()
            .unwrap()
    }

    pub(super) fn current(&self) -> Version {
        self.root.read_pointer().unwrap().unwrap().current
    }

    pub(super) fn paths(&self) -> UpdatePaths {
        UpdatePaths::new(&self.root)
    }

    pub(super) fn recover(&mut self, trial_timeout: Duration) -> Result<Recovered, ApplyError> {
        let options = RecoverOptions {
            trial_timeout: Some(trial_timeout),
            state_db: Some(self.db()),
            abandon: false,
        };
        recover(&self.root, &mut self.host, &options)
    }

    pub(super) fn recover_with_default_wait(&mut self) -> Result<Recovered, ApplyError> {
        let options = RecoverOptions {
            trial_timeout: None,
            state_db: Some(self.db()),
            abandon: false,
        };
        recover(&self.root, &mut self.host, &options)
    }

    pub(super) fn abandon(&mut self) -> Result<Recovered, ApplyError> {
        let options = RecoverOptions {
            trial_timeout: Some(Duration::from_secs(1)),
            state_db: Some(self.db()),
            abandon: true,
        };
        recover(&self.root, &mut self.host, &options)
    }

    pub(super) fn db(&self) -> PathBuf {
        self.state_dir.join("state.sqlite")
    }

    /// Record `record` as the update in progress, as an updater that
    /// stopped at its phase leaves it.
    pub(super) fn leave_pending(&self, record: &UpdateRecord) {
        Journal::open(&self.root).unwrap().save(record).unwrap();
    }

    /// The update the fence names (`<unowned>` for a fence naming none).
    pub(super) fn fence(&self) -> Option<String> {
        fence_id(&self.db())
    }

    /// Fence the state as run `run` of update `id` in this root does.
    pub(super) fn fence_by(&self, id: &str, run: &str) {
        fence_as(&self.db(), id, run, self.root.path());
    }

    /// The user works on the state: one more event.
    pub(super) fn work(&self, id: u64) {
        Store::open(&self.db())
            .unwrap()
            .append(Timestamp::from_millis(id), &[created(id)])
            .unwrap();
    }

    fn rolled_back(&self) -> String {
        let record = last_update(&self.root).unwrap().unwrap();
        match record.phase {
            Phase::RolledBack { reason } => reason,
            other => panic!("expected RolledBack, got {other:?}"),
        }
    }
}

/// The daemon exits only once it has been told the update is recorded, so
/// that must be true by then: an updater that dies next leaves a record
/// `recover` finishes.
#[test]
fn the_daemon_is_told_once_the_update_is_recorded() {
    let mut f = Fixture::new();
    let report = f.root.updates_dir().join("report.json");
    // The daemon stays: the last thing that happened before was the report.
    f.host.foreign_exits.insert(OLD_PID, false);
    let mut request = f.request();
    request.report = Some(report.clone());
    let outcome = apply(&f.root, &mut f.host, &request).unwrap();
    assert!(
        matches!(outcome, ApplyOutcome::Aborted { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        ApplyReport::read(&report),
        Some(ApplyReport::Recorded {
            update_id: "u1".into()
        })
    );
}

/// A daemon that was told stops for the update, however long that takes it:
/// giving up on it would leave none running.
#[test]
fn a_daemon_that_was_told_may_take_its_time_to_exit() {
    let mut f = Fixture::new();
    f.host.exit_takes = Duration::from_secs(5 * 60);
    let mut request = f.request();
    let outcome = apply(&f.root, &mut f.host, &request).unwrap();
    assert!(
        matches!(outcome, ApplyOutcome::Aborted { .. }),
        "one that was not told may be staying: {outcome:?}"
    );
    request.update_id = "u2".into();
    request.report = Some(f.root.updates_dir().join("report.json"));
    let outcome = apply(&f.root, &mut f.host, &request).unwrap();
    assert!(
        matches!(outcome, ApplyOutcome::Committed { .. }),
        "{outcome:?}"
    );
}

/// A daemon that cannot be told would run on, waiting: the update is given
/// up at once, with nothing changed and nothing started.
#[test]
fn an_update_the_daemon_cannot_be_told_of_is_given_up() {
    let mut f = Fixture::new();
    let mut request = f.request();
    request.report = Some(f.root.path().join("no-such-dir").join("report.json"));
    let outcome = apply(&f.root, &mut f.host, &request).unwrap();
    let ApplyOutcome::Aborted {
        reason,
        restarted_pid: None,
    } = outcome
    else {
        panic!("expected an abort, got {outcome:?}");
    };
    assert!(reason.contains("telling the daemon"), "{reason}");
    assert!(f.host.spawned.is_empty());
    assert_eq!(f.current(), v("0.1.0"));
    assert_eq!(pending(&f.root).unwrap(), None);
}

#[test]
fn a_ready_trial_is_committed() {
    let mut f = Fixture::new();
    install_fake_version(&f.root, "0.0.9");
    let outcome = f.apply().unwrap();

    let trial_pid = f.host.spawned[0].pid;
    assert_eq!(
        outcome,
        ApplyOutcome::Committed {
            daemon_pid: trial_pid
        }
    );
    assert_eq!(
        f.root.read_pointer().unwrap().unwrap(),
        Pointer {
            current: v("0.2.0"),
            previous: Some(v("0.1.0"))
        }
    );
    assert!(f.paths().trial_dir("u1").join(COMMIT_FILE).exists());
    assert_eq!(f.host.detached, vec![trial_pid]);
    assert!(f.host.killed.is_empty());
    assert_eq!(
        f.host.spawned_programs(),
        vec![(f.root.program(&v("0.2.0"), DAEMON), true)]
    );
    // The migration's write is kept.
    assert_eq!(f.events(), 2);
    let record = last_update(&f.root).unwrap().unwrap();
    assert_eq!(record.phase, Phase::Committed);
    assert_eq!(
        record.snapshot,
        Snapshot::Taken {
            path: f.paths().snapshot("u1")
        }
    );
    assert!(f.paths().snapshot("u1").exists());
    assert_eq!(pending(&f.root).unwrap(), None);
    // Older versions are pruned; current and previous stay.
    assert_eq!(
        f.root.installed_versions().unwrap(),
        vec![v("0.1.0"), v("0.2.0")]
    );
}

/// Known gap 1: a commit pruned a version already staged for the next
/// update.
#[test]
fn a_commit_keeps_a_version_staged_after_it() {
    let mut f = Fixture::new();
    install_fake_version(&f.root, "0.0.9");
    install_fake_version(&f.root, "0.3.0");
    let outcome = f.apply().unwrap();
    assert!(
        matches!(outcome, ApplyOutcome::Committed { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        f.root.installed_versions().unwrap(),
        vec![v("0.1.0"), v("0.2.0"), v("0.3.0")]
    );
}

#[test]
fn the_trial_gets_the_daemon_options_its_log_a_trial_dir_and_its_run() {
    let mut f = Fixture::new();
    let mut request = f.request();
    request.listen = Some("127.0.0.1:9999".into());
    request.config_dir = Some(f.state_dir.join("config"));
    apply(&f.root, &mut f.host, &request).unwrap();
    let run = last_update(&f.root).unwrap().unwrap().run;
    assert!(!run.is_empty());
    assert_eq!(
        f.host.spawned[0].launch,
        DaemonLaunch {
            state_dir: f.state_dir.clone(),
            config_dir: Some(f.state_dir.join("config")),
            listen: Some("127.0.0.1:9999".into()),
            log_file: Some(f.paths().log(&v("0.2.0"))),
            trial: Some(TrialLaunch {
                dir: f.paths().trial_dir("u1"),
                update_id: "u1".into(),
                run,
            }),
        }
    );
}

#[test]
fn a_trial_that_exits_early_is_rolled_back() {
    let mut f = Fixture::new();
    f.host.daemon(&f.root, &v("0.2.0"), Behaviour::ExitsEarly);
    let outcome = f.apply().unwrap();

    let ApplyOutcome::RolledBack {
        reason,
        restarted_pid,
    } = outcome
    else {
        panic!("expected a rollback, got {outcome:?}");
    };
    assert!(reason.contains("exited before it was ready"), "{reason}");
    assert_eq!(f.current(), v("0.1.0"));
    assert_eq!(f.events(), 1, "the snapshot was restored");
    // The old version runs again, as a normal daemon.
    assert_eq!(
        f.host.spawned_programs(),
        vec![
            (f.root.program(&v("0.2.0"), DAEMON), true),
            (f.root.program(&v("0.1.0"), DAEMON), false),
        ]
    );
    assert_eq!(restarted_pid, Some(f.host.spawned[1].pid));
    assert_eq!(f.host.detached, vec![f.host.spawned[1].pid]);
    assert!(f.rolled_back().contains("exited before it was ready"));
    assert_eq!(pending(&f.root).unwrap(), None);
    assert!(!f.paths().trial_dir("u1").join(COMMIT_FILE).exists());
}

#[test]
fn a_trial_that_never_gets_ready_is_killed_after_the_timeout() {
    let mut f = Fixture::new();
    f.host.daemon(&f.root, &v("0.2.0"), Behaviour::Hangs);
    let outcome = f.apply().unwrap();
    assert!(matches!(outcome, ApplyOutcome::RolledBack { .. }));
    assert!(f.host.elapsed >= Duration::from_secs(20));
    assert!(f.host.elapsed < Duration::from_secs(21));
    assert_eq!(f.host.killed, vec![f.host.spawned[0].pid]);
    assert!(f.rolled_back().contains("was not ready within"));
    assert_eq!(f.current(), v("0.1.0"));
}

#[test]
fn a_slow_trial_within_the_timeout_is_committed() {
    let mut f = Fixture::new();
    f.host.daemon(
        &f.root,
        &v("0.2.0"),
        Behaviour::ReadyAfter(Duration::from_secs(5)),
    );
    assert!(matches!(f.apply().unwrap(), ApplyOutcome::Committed { .. }));
    assert!(f.host.elapsed >= Duration::from_secs(5));
    assert_eq!(f.current(), v("0.2.0"));
}

#[test]
fn a_ready_file_from_another_process_is_ignored() {
    let mut f = Fixture::new();
    f.host
        .daemon(&f.root, &v("0.2.0"), Behaviour::ReadyWithWrongPid);
    assert!(matches!(
        f.apply().unwrap(),
        ApplyOutcome::RolledBack { .. }
    ));
    assert_eq!(f.current(), v("0.1.0"));
}

#[test]
fn a_trial_that_cannot_start_is_rolled_back() {
    let mut f = Fixture::new();
    f.host.daemon(&f.root, &v("0.2.0"), Behaviour::FailsToSpawn);
    let outcome = f.apply().unwrap();
    assert!(matches!(
        outcome,
        ApplyOutcome::RolledBack {
            restarted_pid: Some(_),
            ..
        }
    ));
    assert!(f.rolled_back().contains("starting"));
    assert_eq!(f.current(), v("0.1.0"));
    assert_eq!(f.events(), 1);
}

#[test]
fn a_daemon_that_does_not_stop_aborts_without_changes() {
    let mut f = Fixture::new();
    f.host.foreign_exits.insert(OLD_PID, false);
    let outcome = f.apply().unwrap();
    assert!(matches!(outcome, ApplyOutcome::Aborted { .. }));
    assert!(f.host.spawned.is_empty());
    assert!(!f.paths().snapshot("u1").exists());
    assert_eq!(f.current(), v("0.1.0"));
    let record = last_update(&f.root).unwrap().unwrap();
    assert!(matches!(record.phase, Phase::Aborted { .. }));
}

#[test]
fn without_a_running_daemon_a_failed_trial_starts_nothing() {
    let mut f = Fixture::new();
    f.host.daemon(&f.root, &v("0.2.0"), Behaviour::ExitsEarly);
    let mut request = f.request();
    request.old_daemon_pid = None;
    let outcome = apply(&f.root, &mut f.host, &request).unwrap();
    assert!(matches!(
        outcome,
        ApplyOutcome::RolledBack {
            restarted_pid: None,
            ..
        }
    ));
    assert_eq!(f.host.spawned.len(), 1);
}

#[test]
fn a_missing_database_is_removed_again_on_rollback() {
    let mut f = Fixture::new();
    oneiric_store::remove(&DbLock::try_acquire(&f.state_dir.join("state.sqlite")).unwrap())
        .unwrap();
    f.host.daemon(&f.root, &v("0.2.0"), Behaviour::ExitsEarly);
    assert!(matches!(
        f.apply().unwrap(),
        ApplyOutcome::RolledBack { .. }
    ));
    assert!(!f.state_dir.join("state.sqlite").exists());
}

#[test]
fn an_unstaged_version_is_refused_before_anything_happens() {
    let mut f = Fixture::new();
    let mut request = f.request();
    request.to = v("0.3.0");
    assert!(matches!(
        apply(&f.root, &mut f.host, &request),
        Err(ApplyError::Layout(LayoutError::Incomplete { .. }))
    ));
    assert_eq!(pending(&f.root).unwrap(), None);
    assert!(f.host.spawned.is_empty());
}

#[test]
fn the_current_version_is_refused() {
    let mut f = Fixture::new();
    let mut request = f.request();
    request.to = v("0.1.0");
    assert!(matches!(
        apply(&f.root, &mut f.host, &request),
        Err(ApplyError::AlreadyCurrent(_))
    ));
}

#[test]
fn update_ids_must_be_plain_names() {
    let mut f = Fixture::new();
    let mut request = f.request();
    request.update_id = "../x".into();
    assert!(matches!(
        apply(&f.root, &mut f.host, &request),
        Err(ApplyError::BadId(_))
    ));
}

#[test]
fn another_update_in_flight_blocks_a_new_one() {
    let mut f = Fixture::new();
    let other = UpdateRecord {
        id: "other".into(),
        from: v("0.1.0"),
        from_previous: None,
        to: v("0.2.0"),
        state_db: f.state_dir.join("state.sqlite"),
        snapshot: Snapshot::NotTaken,
        phase: Phase::WaitingForOldDaemon,
        run: "r0".into(),
    };
    std::fs::create_dir_all(f.root.updates_dir()).unwrap();
    f.leave_pending(&other);
    assert!(matches!(f.apply(), Err(ApplyError::InFlight(id)) if id == "other"));
    assert!(f.host.spawned.is_empty());
}

/// Leave an update as an updater that died during the trial would: pending
/// record in the trial phase, state fenced for it, snapshot taken, state
/// changed, pointer maybe switched, commit maybe written.
pub(super) fn interrupted_during_trial(f: &mut Fixture, pointer_switched: bool, committed: bool) {
    std::fs::create_dir_all(f.paths().snapshots()).unwrap();
    std::fs::create_dir_all(f.paths().trial_dir("u1")).unwrap();
    oneiric_store::snapshot(
        &DbLock::try_acquire(&f.state_dir.join("state.sqlite")).unwrap(),
        &f.paths().snapshot("u1"),
    )
    .unwrap();
    {
        let mut store = Store::open(&f.state_dir.join("state.sqlite")).unwrap();
        store
            .append(Timestamp::from_millis(3), &[created(3)])
            .unwrap();
    }
    if pointer_switched {
        f.root.activate(&v("0.2.0")).unwrap();
    }
    if committed {
        std::fs::write(f.paths().trial_dir("u1").join(COMMIT_FILE), b"run-1").unwrap();
    }
    f.fence_by("u1", "run-1");
    let record = UpdateRecord {
        id: "u1".into(),
        from: v("0.1.0"),
        from_previous: None,
        to: v("0.2.0"),
        state_db: f.state_dir.join("state.sqlite"),
        snapshot: Snapshot::Taken {
            path: f.paths().snapshot("u1"),
        },
        phase: Phase::Trial { pid: 777 },
        run: "run-1".into(),
    };
    f.leave_pending(&record);
}

// ---- Review findings: each test reproduces one bug first. ----

fn fence_as(db: &Path, id: &str, run: &str, root: &Path) {
    DbLock::try_acquire(db)
        .unwrap()
        .raise(&UpdateFence {
            update_id: id.into(),
            run: run.into(),
            root: root.to_owned(),
        })
        .unwrap();
}

/// The update the fence on `db` names (`<unowned>` for a fence naming none).
fn fence_id(db: &Path) -> Option<String> {
    oneiric_install::custody::read_fence(db)
        .unwrap()
        .map(|fence| fence.update_id().unwrap_or("<unowned>").to_owned())
}

/// Delete the fence file, as a user might.
pub(super) fn remove_fence_by_hand(db: &Path) {
    std::fs::remove_file(oneiric_install::custody::fence_path(db)).unwrap();
}

/// Hold an exclusive lock on `path` as another process would.
pub(super) fn hold_lock(path: &Path) -> std::fs::File {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .unwrap();
    file.lock().unwrap();
    file
}

#[test]
fn a_failed_snapshot_changes_nothing_and_restarts_the_old_daemon() {
    let mut f = Fixture::new();
    // A file SQLite cannot read: VACUUM INTO fails.
    let db = f.state_dir.join("state.sqlite");
    oneiric_store_remove_all(&db);
    std::fs::write(&db, b"not a database, but the user's file all the same").unwrap();

    let outcome = f.apply().unwrap();

    assert!(
        matches!(outcome, ApplyOutcome::Aborted { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        std::fs::read(&db).unwrap(),
        b"not a database, but the user's file all the same"
    );
    // No trial ran; the old daemon (which had stopped) runs again.
    assert_eq!(
        f.host.spawned_programs(),
        vec![(f.root.program(&v("0.1.0"), DAEMON), false)]
    );
    assert_eq!(f.current(), v("0.1.0"));
    let record = last_update(&f.root).unwrap().unwrap();
    assert!(matches!(record.phase, Phase::Aborted { .. }), "{record:?}");
}

fn oneiric_store_remove_all(db: &Path) {
    for suffix in ["", "-wal", "-shm"] {
        let mut name = db.as_os_str().to_owned();
        name.push(suffix);
        let _ = std::fs::remove_file(PathBuf::from(name));
    }
}

#[test]
fn retrying_an_update_after_a_rollback_takes_a_fresh_snapshot() {
    let mut f = Fixture::new();
    f.host.daemon(&f.root, &v("0.2.0"), Behaviour::FailsToSpawn);
    let ApplyOutcome::RolledBack { restarted_pid, .. } = f.apply().unwrap() else {
        panic!("the first attempt did not roll back");
    };
    assert!(restarted_pid.is_some());
    // The user keeps working on the old version.
    {
        let mut store = Store::open(&f.state_dir.join("state.sqlite")).unwrap();
        store
            .append(Timestamp::from_millis(2), &[created(2)])
            .unwrap();
    }
    assert_eq!(f.events(), 2);
    // The same update is retried (by the old daemon started again, which
    // passes its own PID) and fails again: the work stays.
    let mut request = f.request();
    request.old_daemon_pid = restarted_pid;
    assert!(matches!(
        apply(&f.root, &mut f.host, &request).unwrap(),
        ApplyOutcome::RolledBack { .. }
    ));
    assert_eq!(f.events(), 2, "the rollback restored a stale snapshot");
}

#[test]
fn a_finished_rollback_leaves_no_snapshot_behind() {
    let mut f = Fixture::new();
    f.host.daemon(&f.root, &v("0.2.0"), Behaviour::FailsToSpawn);
    f.apply().unwrap();
    assert!(!f.paths().snapshot("u1").exists());
}

#[test]
fn a_relative_state_dir_is_refused() {
    let mut f = Fixture::new();
    let mut request = f.request();
    request.state_dir = PathBuf::from("relative-state");
    assert!(
        matches!(
            apply(&f.root, &mut f.host, &request),
            Err(ApplyError::RelativePath(_))
        ),
        "a relative state dir means something else to the trial"
    );
    assert!(f.host.spawned.is_empty());
    assert_eq!(pending(&f.root).unwrap(), None);
}

#[test]
fn apply_refuses_while_another_updater_runs() {
    let mut f = Fixture::new();
    let _held = hold_lock(&f.root.updates_dir().join("update.lock"));
    assert!(matches!(f.apply(), Err(ApplyError::Busy)));
    assert!(f.host.spawned.is_empty());
}

#[test]
fn apply_aborts_while_a_daemon_holds_the_state() {
    let mut f = Fixture::new();
    let _daemon = hold_lock(&f.state_dir.join("state.sqlite.lock"));
    let mut request = f.request();
    // Nobody says a daemon is running, but one is.
    request.old_daemon_pid = None;
    request.exit_timeout = Duration::from_secs(2);
    let outcome = apply(&f.root, &mut f.host, &request).unwrap();
    assert!(
        matches!(outcome, ApplyOutcome::Aborted { .. }),
        "{outcome:?}"
    );
    assert!(
        f.host.spawned.is_empty(),
        "a trial migrated under a live daemon"
    );
    assert!(!f.paths().snapshot("u1").exists());
}

#[test]
fn the_same_update_cannot_start_again_while_it_is_in_flight() {
    let mut f = Fixture::new();
    interrupted_during_trial(&mut f, false, false);
    assert!(matches!(f.apply(), Err(ApplyError::InFlight(id)) if id == "u1"));
    assert!(f.host.spawned.is_empty());
    assert!(f.paths().trial_dir("u1").exists());
}

#[test]
fn a_snapshot_that_will_not_fit_aborts_before_any_change() {
    let mut f = Fixture::new();
    f.host.free_space = Some(1024);
    let outcome = f.apply().unwrap();
    let ApplyOutcome::Aborted { reason, .. } = outcome else {
        panic!("expected an abort, got {outcome:?}");
    };
    assert!(reason.contains("space"), "{reason}");
    assert_eq!(f.events(), 1);
    assert!(!f.paths().snapshot("u1").exists());
    assert_eq!(
        f.host.spawned_programs(),
        vec![(f.root.program(&v("0.1.0"), DAEMON), false)]
    );
}

#[test]
fn the_rollback_is_recorded_as_final_before_the_old_daemon_starts() {
    let mut f = Fixture::new();
    f.host.daemon(&f.root, &v("0.2.0"), Behaviour::ExitsEarly);
    f.host.watch_pending = Some(f.paths().pending());
    assert!(matches!(
        f.apply().unwrap(),
        ApplyOutcome::RolledBack { .. }
    ));
    let at_restart = f.host.phases_at_spawn.last().unwrap().clone().unwrap();
    assert!(
        matches!(at_restart, Phase::RolledBack { .. }),
        "{at_restart:?}"
    );
}

#[test]
fn a_restore_that_fails_keeps_the_update_pending_for_recovery() {
    let mut f = Fixture::new();
    f.host.daemon(&f.root, &v("0.2.0"), Behaviour::ExitsEarly);
    // Something occupies the path the restore copies the snapshot to.
    let blocker = f.state_dir.join("state.sqlite-restore");
    std::fs::create_dir_all(&blocker).unwrap();
    std::fs::write(blocker.join("x"), b"x").unwrap();

    assert!(matches!(
        f.apply(),
        Err(ApplyError::RollbackIncomplete { .. })
    ));
    let record = pending(&f.root).unwrap().unwrap();
    assert!(!record.phase.is_final(), "{record:?}");
    assert!(f.paths().snapshot("u1").exists(), "the snapshot is kept");
    assert_eq!(f.host.spawned.len(), 1, "the old daemon is not started");
    assert_eq!(
        f.fence().as_deref(),
        Some("u1"),
        "the fence keeps other daemons off the half-restored state"
    );

    // Once the obstacle is gone, recovery finishes the rollback.
    std::fs::remove_dir_all(&blocker).unwrap();
    let record = f.recover(Duration::from_secs(1)).unwrap().finished();
    assert!(matches!(record.phase, Phase::RolledBack { .. }));
    assert_eq!(f.events(), 1);
    assert_eq!(
        oneiric_install::custody::read_fence(&f.state_dir.join("state.sqlite")).unwrap(),
        None
    );
}

#[test]
fn a_committed_update_lifts_the_fence() {
    let mut f = Fixture::new();
    f.apply().unwrap();
    assert_eq!(
        oneiric_install::custody::read_fence(&f.state_dir.join("state.sqlite")).unwrap(),
        None
    );
}

#[test]
fn a_failed_pid_wait_is_not_proof_the_daemon_stopped() {
    let mut f = Fixture::new();
    f.host.wait_fails = true;
    let _daemon = hold_lock(&f.state_dir.join("state.sqlite.lock"));
    let mut request = f.request();
    request.exit_timeout = Duration::from_secs(2);
    let outcome = apply(&f.root, &mut f.host, &request).unwrap();
    let ApplyOutcome::Aborted {
        reason,
        restarted_pid,
    } = outcome
    else {
        panic!("expected an abort, got {outcome:?}");
    };
    assert!(reason.contains("access denied"), "{reason}");
    assert_eq!(restarted_pid, None, "another daemon still runs");
    assert!(f.host.spawned.is_empty());
}

#[test]
fn a_failed_pid_wait_is_fine_once_the_state_is_free() {
    let mut f = Fixture::new();
    f.host.wait_fails = true;
    assert!(matches!(f.apply().unwrap(), ApplyOutcome::Committed { .. }));
}

// ---- Re-review findings: each test reproduces one bug first. ----

/// Replace the fence with something that cannot be removed as a file.
fn make_fence_stuck(db: &Path) {
    let fence = oneiric_install::custody::fence_path(db);
    std::fs::remove_file(&fence).unwrap();
    std::fs::create_dir_all(fence.join("stuck")).unwrap();
}

fn unstick_fence(db: &Path) {
    std::fs::remove_dir_all(oneiric_install::custody::fence_path(db)).unwrap();
}

/// Finding 2: a commit whose fence cannot be lifted is not finished: the
/// next normal daemon would refuse to start, and nothing would say why.
#[test]
fn a_commit_whose_fence_cannot_be_lifted_stays_pending() {
    let mut f = Fixture::new();
    let db = f.db();
    f.host.on_trial = Some(Box::new(move || make_fence_stuck(&db)));

    let err = f.apply().unwrap_err();

    assert!(matches!(err, ApplyError::Unfinished { .. }), "{err}");
    let record = pending(&f.root).unwrap().expect("the update stays pending");
    assert_eq!(record.phase, Phase::Committed);
    assert_eq!(f.current(), v("0.2.0"));

    unstick_fence(&f.db());
    let record = f.recover(Duration::from_secs(1)).unwrap().finished();
    assert_eq!(record.phase, Phase::Committed);
    assert_eq!(f.fence(), None);
    assert_eq!(pending(&f.root).unwrap(), None);
}

/// Finding 2: a rollback whose fence cannot be lifted must not start the
/// old daemon (it would exit at once) or report success.
#[test]
fn a_rollback_whose_fence_cannot_be_lifted_starts_nothing() {
    let mut f = Fixture::new();
    f.host.daemon(&f.root, &v("0.2.0"), Behaviour::ExitsEarly);
    let db = f.db();
    f.host.on_trial = Some(Box::new(move || make_fence_stuck(&db)));

    let err = f.apply().unwrap_err();

    assert!(matches!(err, ApplyError::Unfinished { .. }), "{err}");
    assert_eq!(f.host.spawned.len(), 1, "the old daemon was started");
    let record = pending(&f.root).unwrap().expect("the update stays pending");
    assert!(matches!(record.phase, Phase::RolledBack { .. }));
    assert_eq!(f.events(), 1);

    unstick_fence(&f.db());
    let record = f.recover(Duration::from_secs(1)).unwrap().finished();
    assert!(matches!(record.phase, Phase::RolledBack { .. }));
    assert_eq!(f.events(), 1, "restored only once");
    assert_eq!(f.fence(), None);
}

/// Finding 3: an id that a committed update used is single-use; its trial
/// directory (with its commit file) and snapshot belong to that update.
#[test]
fn the_id_of_the_last_committed_update_cannot_be_reused() {
    let mut f = Fixture::new();
    f.apply().unwrap();
    install_fake_version(&f.root, "0.3.0");
    let mut request = f.request();
    request.to = v("0.3.0");
    request.old_daemon_pid = None;

    let err = apply(&f.root, &mut f.host, &request).unwrap_err();

    assert!(
        matches!(&err, ApplyError::IdUsed(id) if id == "u1"),
        "{err}"
    );
    assert_eq!(f.current(), v("0.2.0"));
    assert!(f.paths().snapshot("u1").exists(), "the backup was deleted");
}

#[test]
fn a_stale_trial_dir_is_cleared_before_the_update_is_recorded() {
    let mut f = Fixture::new();
    std::fs::create_dir_all(f.paths().trial_dir("u1")).unwrap();
    std::fs::write(f.paths().trial_dir("u1").join(COMMIT_FILE), b"run-0").unwrap();
    // The update aborts before its trial would have cleared the directory.
    f.host.foreign_exits.insert(OLD_PID, false);
    assert!(matches!(f.apply().unwrap(), ApplyOutcome::Aborted { .. }));
    assert!(!f.paths().trial_dir("u1").join(COMMIT_FILE).exists());
}

/// Finding 6: a rollback that cannot put the old version back is not a
/// rollback: it stays pending and fenced, and starts nothing.
#[test]
fn a_rollback_that_cannot_restore_the_pointer_stays_pending() {
    let mut f = Fixture::new();
    let root = f.root.clone();
    f.host.on_trial = Some(Box::new(move || {
        // The pointer names the new version (something else switched it),
        // and it can no longer be written: the commit's own switch fails,
        // and so does putting the old version back.
        root.write_pointer(&Pointer {
            current: v("0.2.0"),
            previous: Some(v("0.1.0")),
        })
        .unwrap();
        let mut blocker = root.pointer_path().into_os_string();
        blocker.push(".tmp");
        std::fs::create_dir_all(PathBuf::from(blocker).join("x")).unwrap();
    }));

    let err = f.apply().unwrap_err();

    assert!(
        matches!(err, ApplyError::RollbackIncomplete { .. }),
        "{err}"
    );
    let record = pending(&f.root).unwrap().expect("the update stays pending");
    assert!(!record.phase.is_final(), "{record:?}");
    assert_eq!(f.fence().as_deref(), Some("u1"));
    assert_eq!(f.host.spawned.len(), 1, "the old daemon was started");
}

/// Finding 7: on one volume the snapshot and the restore's staging copy
/// both need room; each check alone undercounted by a whole database.
#[test]
fn one_volume_needs_room_for_the_snapshot_and_the_restore_copy() {
    let mut f = Fixture::new();
    let footprint = oneiric_store::footprint(&f.db());
    f.host.free_space = Some(2 * footprint + SPACE_MARGIN - 1);
    let outcome = f.apply().unwrap();
    let ApplyOutcome::Aborted { reason, .. } = outcome else {
        panic!("expected an abort, got {outcome:?}");
    };
    assert!(reason.contains("space"), "{reason}");
    assert_eq!(f.current(), v("0.1.0"));
}

#[test]
fn one_volume_with_room_for_both_copies_is_enough() {
    let mut f = Fixture::new();
    let footprint = oneiric_store::footprint(&f.db());
    f.host.free_space = Some(2 * footprint + SPACE_MARGIN);
    assert!(matches!(f.apply().unwrap(), ApplyOutcome::Committed { .. }));
}

#[test]
fn separate_volumes_each_need_room_for_one_copy() {
    let mut f = Fixture::new();
    let footprint = oneiric_store::footprint(&f.db());
    f.host.free_space = Some(footprint + SPACE_MARGIN);
    f.host.snapshots_volume = Some(footprint + SPACE_MARGIN);
    assert!(matches!(f.apply().unwrap(), ApplyOutcome::Committed { .. }));

    let mut f = Fixture::new();
    f.host.free_space = Some(footprint + SPACE_MARGIN);
    f.host.snapshots_volume = Some(footprint + SPACE_MARGIN - 1);
    assert!(matches!(f.apply().unwrap(), ApplyOutcome::Aborted { .. }));
}

/// Finding 9: the pointer is read only under the updater lock, so a check
/// against it cannot be stale. While another updater runs, nothing is
/// decided from it.
#[test]
fn the_pointer_is_read_only_under_the_updater_lock() {
    let mut f = Fixture::new();
    let _held = hold_lock(&f.root.updates_dir().join("update.lock"));
    let mut request = f.request();
    request.to = v("0.1.0");
    assert!(matches!(
        apply(&f.root, &mut f.host, &request),
        Err(ApplyError::Busy)
    ));
}

/// An earlier run of the same id fenced the state and died; this run
/// cannot take the state and aborts. Without the database lock it lifts
/// only its own run's fence, so the orphan stays for the next holder of
/// the lock: `recover` lifts it, and a daemon starts again.
#[test]
fn an_abort_without_the_lock_leaves_an_orphan_for_the_next_holder() {
    let mut f = Fixture::new();
    f.fence_by("u1", "run-earlier");
    let held = hold_lock(&DbLock::lock_path(&f.db()));
    let mut request = f.request();
    request.exit_timeout = Duration::from_secs(1);
    let outcome = apply(&f.root, &mut f.host, &request).unwrap();
    assert!(
        matches!(outcome, ApplyOutcome::Aborted { .. }),
        "{outcome:?}"
    );
    assert_eq!(f.fence().as_deref(), Some("u1"));
    drop(held);
    assert_eq!(
        f.recover(Duration::from_secs(1)).unwrap(),
        Recovered::ClearedFence {
            update_id: Some("u1".into())
        }
    );
    assert_eq!(f.fence(), None);
    custody::admit(&f.db(), Role::Daemon, &mut RealTime).unwrap();
}

#[test]
fn an_abort_leaves_another_updates_fence_alone() {
    let mut f = Fixture::new();
    f.fence_by("other", "run-other");
    f.host.foreign_exits.insert(OLD_PID, false);
    assert!(matches!(f.apply().unwrap(), ApplyOutcome::Aborted { .. }));
    assert_eq!(f.fence().as_deref(), Some("other"));
}

// ---- Re-check findings: each test reproduces one bug first. ----

/// Another daemon (a trial, say) holds the database lock until the
/// updater first waits for it; then the fence goes away by hand, the
/// holder lets go and a normal daemon does the user's work `id`, as in
/// the reviewer's experiment x5.
pub(super) fn fence_goes_while_waiting(f: &mut Fixture, refence: Option<(&str, &str)>) {
    let db = f.db();
    let root = f.root.path().to_owned();
    let refence = refence.map(|(id, run)| (id.to_owned(), run.to_owned()));
    let mut held = Some(DbLock::try_acquire(&db).unwrap());
    f.host.on_sleep = Some(Box::new(move || {
        if let Some(lock) = held.take() {
            remove_fence_by_hand(&db);
            drop(lock);
            Store::open(&db)
                .unwrap()
                .append(Timestamp::from_millis(5), &[created(5)])
                .unwrap();
            if let Some((id, run)) = &refence {
                fence_as(&db, id, run, &root);
            }
        }
    }));
}

/// Re-check finding 1, in `apply`: a rollback that waits for the lock must
/// also find its own fence still up before it restores.
#[test]
fn a_rollback_keeps_the_database_when_the_fence_goes_while_it_waits() {
    let mut f = Fixture::new();
    f.host.daemon(&f.root, &v("0.2.0"), Behaviour::ExitsEarly);
    let db = f.db();
    let held = std::rc::Rc::new(std::cell::RefCell::new(None));
    let slot = held.clone();
    f.host.on_trial = Some(Box::new(move || {
        *slot.borrow_mut() = Some(DbLock::try_acquire(&db).unwrap());
    }));
    let db = f.db();
    f.host.on_sleep = Some(Box::new(move || {
        if let Some(lock) = held.borrow_mut().take() {
            remove_fence_by_hand(&db);
            drop(lock);
            Store::open(&db)
                .unwrap()
                .append(Timestamp::from_millis(5), &[created(5)])
                .unwrap();
        }
    }));

    let outcome = f.apply().unwrap();

    assert!(
        matches!(outcome, ApplyOutcome::Abandoned { .. }),
        "{outcome:?}"
    );
    assert_eq!(f.events(), 3, "the rollback restored over the user's work");
    assert_eq!(f.current(), v("0.1.0"));
    let last = last_update(&f.root).unwrap().unwrap();
    assert!(matches!(last.phase, Phase::Abandoned { .. }), "{last:?}");
}

/// A second install root on the same state, with nothing pending.
pub(super) fn other_root(f: &Fixture) -> InstallRoot {
    let root = InstallRoot::new(f.root.path().with_file_name("other-root"));
    install_fake_version(&root, "0.1.0");
    root.activate(&v("0.1.0")).unwrap();
    install_fake_version(&root, "0.2.0");
    root
}

/// Re-check finding 1: `apply` never fences over (or lifts) the fence of
/// an update still pending elsewhere.
#[test]
fn apply_leaves_a_pending_updates_fence_alone() {
    let mut f = Fixture::new();
    interrupted_during_trial(&mut f, false, false);
    let other = other_root(&f);
    let mut request = f.request();
    request.update_id = "u2".into();

    let outcome = apply(&other, &mut f.host, &request).unwrap();

    assert!(
        matches!(outcome, ApplyOutcome::Aborted { .. }),
        "{outcome:?}"
    );
    assert_eq!(f.fence().as_deref(), Some("u1"));
    assert_eq!(f.events(), 2);
}

/// A fence whose update is no longer pending anywhere blocks nobody's
/// update: `apply` lifts it (holding the database lock) and goes on.
#[test]
fn apply_replaces_a_fence_no_update_owns() {
    let mut f = Fixture::new();
    f.fence_by("u-crashed", "run-crashed");
    assert!(matches!(f.apply().unwrap(), ApplyOutcome::Committed { .. }));
    assert_eq!(f.fence(), None);
}

/// Append about `mib` MiB of events, as a long-used install would have.
fn grow_log(f: &Fixture, mib: u64) {
    let mut store = Store::open(&f.db()).unwrap();
    for id in 0..mib {
        let event = Event::ThreadCreated {
            thread_id: ThreadId::new(1000 + id),
            project_id: None,
            title: "x".repeat(1024 * 1024),
            created_at: Timestamp::from_millis(1),
            created_by: None,
        };
        store.append(Timestamp::from_millis(2), &[event]).unwrap();
    }
}

/// Re-check finding 3: replaying the log takes longer the larger it is,
/// so a fixed ready timeout rolls back a healthy update of a large log.
#[test]
fn a_large_database_gives_the_trial_longer_to_get_ready() {
    let mut f = Fixture::new();
    grow_log(&f, 40);
    f.host.daemon(
        &f.root,
        &v("0.2.0"),
        Behaviour::ReadyAfter(Duration::from_secs(90)),
    );
    let mut request = f.request();
    request.ready_timeout = None;

    let outcome = apply(&f.root, &mut f.host, &request).unwrap();

    assert!(
        matches!(outcome, ApplyOutcome::Committed { .. }),
        "{outcome:?}"
    );
}

#[test]
fn a_small_database_keeps_the_base_ready_timeout() {
    let mut f = Fixture::new();
    f.host.daemon(
        &f.root,
        &v("0.2.0"),
        Behaviour::ReadyAfter(Duration::from_secs(90)),
    );
    let mut request = f.request();
    request.ready_timeout = None;

    let outcome = apply(&f.root, &mut f.host, &request).unwrap();

    assert!(
        matches!(outcome, ApplyOutcome::RolledBack { .. }),
        "{outcome:?}"
    );
}
