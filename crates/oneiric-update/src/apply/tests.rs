//! The apply state machine against a fake host: no real processes, a fake
//! clock, a real install root and a real SQLite store on disk.

use std::collections::HashMap;

use oneiric_core::{Event, ThreadId, Timestamp};
use oneiric_store::{DbLock, Store};

use super::*;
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
struct FakeChild {
    pid: u32,
}

#[derive(Debug)]
struct Spawned {
    pid: u32,
    program: PathBuf,
    args: Vec<OsString>,
    exited: bool,
    ready_at: Option<Duration>,
    /// A live trial holds the database lock, as the real daemon does.
    lock: Option<DbLock>,
}

struct FakeHost {
    start: Instant,
    elapsed: Duration,
    behaviours: HashMap<PathBuf, Behaviour>,
    /// What `wait_for_exit` answers for each foreign PID.
    foreign_exits: HashMap<u32, bool>,
    spawned: Vec<Spawned>,
    killed: Vec<u32>,
    detached: Vec<u32>,
    next_pid: u32,
    /// What `available_space` answers; `None` means unknown.
    free_space: Option<u64>,
    /// If set, the phase in this pending record whenever a daemon starts.
    watch_pending: Option<PathBuf>,
    phases_at_spawn: Vec<Option<Phase>>,
    /// `wait_for_exit` fails (cannot open the process, for example).
    wait_fails: bool,
}

impl FakeHost {
    fn new() -> Self {
        Self {
            start: Instant::now(),
            elapsed: Duration::ZERO,
            behaviours: HashMap::new(),
            foreign_exits: HashMap::new(),
            spawned: Vec::new(),
            killed: Vec::new(),
            detached: Vec::new(),
            next_pid: 1000,
            free_space: None,
            watch_pending: None,
            phases_at_spawn: Vec::new(),
            wait_fails: false,
        }
    }

    fn daemon(&mut self, root: &InstallRoot, version: &Version, behaviour: Behaviour) {
        self.behaviours
            .insert(root.program(version, DAEMON), behaviour);
    }

    fn trial_dir(args: &[OsString]) -> Option<PathBuf> {
        let at = args.iter().position(|a| a == "--trial-dir")?;
        args.get(at + 1).map(PathBuf::from)
    }

    fn state_db(args: &[OsString]) -> PathBuf {
        let at = args.iter().position(|a| a == "--state-dir").unwrap();
        PathBuf::from(&args[at + 1]).join("state.sqlite")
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
            .map(|s| (s.program.clone(), Self::trial_dir(&s.args).is_some()))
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
        if !exits {
            self.elapsed += timeout;
        }
        Ok(exits)
    }

    fn spawn_daemon(
        &mut self,
        program: &Path,
        args: &[OsString],
        _log: &Path,
    ) -> io::Result<FakeChild> {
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
        let trial = Self::trial_dir(args);
        let mut spawned = Spawned {
            pid,
            program: program.to_owned(),
            args: args.to_vec(),
            exited: false,
            ready_at: None,
            lock: None,
        };
        if trial.is_some() {
            match DbLock::try_acquire(&Self::state_db(args)) {
                Ok(lock) => spawned.lock = Some(lock),
                Err(_) => {
                    // Like the real daemon: no lock, no start.
                    spawned.exited = true;
                    self.spawned.push(spawned);
                    return Ok(FakeChild { pid });
                }
            }
        }
        if trial.is_some() && matches!(behaviour, Behaviour::Ready | Behaviour::ExitsEarly) {
            // A trial migrates first: the database changes either way.
            let mut store = Store::open(&Self::state_db(args)).unwrap();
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

    fn now(&self) -> Instant {
        self.start + self.elapsed
    }

    fn available_space(&self, _dir: &Path) -> io::Result<Option<u64>> {
        Ok(self.free_space)
    }

    fn sleep(&mut self, duration: Duration) {
        self.elapsed += duration;
        let now = self.elapsed;
        for s in &mut self.spawned {
            if let Some(at) = s.ready_at
                && at <= now
                && !s.exited
            {
                s.ready_at = None;
                Self::write_ready(&Self::trial_dir(&s.args).unwrap(), s.pid);
            }
        }
    }
}

fn created(id: u64) -> Event {
    Event::ThreadCreated {
        thread_id: ThreadId::new(id),
        title: format!("thread {id}"),
        created_at: Timestamp::from_millis(1),
    }
}

fn v(text: &str) -> Version {
    text.parse().unwrap()
}

const OLD_PID: u32 = 42;

struct Fixture {
    _dir: tempfile::TempDir,
    root: InstallRoot,
    state_dir: PathBuf,
    host: FakeHost,
}

impl Fixture {
    /// 0.1.0 is current and running with one event in its state; 0.2.0 is
    /// staged.
    fn new() -> Self {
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
            listen: None,
            exit_timeout: Duration::from_secs(30),
            ready_timeout: Duration::from_secs(20),
        }
    }

    fn apply(&mut self) -> Result<ApplyOutcome, ApplyError> {
        let request = self.request();
        apply(&self.root, &mut self.host, &request)
    }

    fn events(&self) -> u64 {
        Store::open(&self.state_dir.join("state.sqlite"))
            .unwrap()
            .latest_seq()
            .unwrap()
    }

    fn current(&self) -> Version {
        self.root.read_pointer().unwrap().unwrap().current
    }

    fn paths(&self) -> UpdatePaths {
        UpdatePaths::new(&self.root)
    }

    fn rolled_back(&self) -> String {
        let record = last_update(&self.root).unwrap().unwrap();
        match record.phase {
            Phase::RolledBack { reason } => reason,
            other => panic!("expected RolledBack, got {other:?}"),
        }
    }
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

#[test]
fn the_trial_gets_the_daemon_arguments_and_a_trial_dir() {
    let mut f = Fixture::new();
    let mut request = f.request();
    request.listen = Some("127.0.0.1:9999".into());
    apply(&f.root, &mut f.host, &request).unwrap();
    let args: Vec<String> = f.host.spawned[0]
        .args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        args,
        vec![
            "--state-dir".to_owned(),
            f.state_dir.display().to_string(),
            "--listen".into(),
            "127.0.0.1:9999".into(),
            "--trial-dir".into(),
            f.paths().trial_dir("u1").display().to_string(),
            "--update-id".into(),
            "u1".into(),
        ]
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
    DbLock::try_acquire(&f.state_dir.join("state.sqlite"))
        .unwrap()
        .remove()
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
    };
    std::fs::create_dir_all(f.root.updates_dir()).unwrap();
    save_record(&f.paths().pending(), &other).unwrap();
    assert!(matches!(f.apply(), Err(ApplyError::InFlight(id)) if id == "other"));
    assert!(f.host.spawned.is_empty());
}

/// Leave an update as an updater that died during the trial would: pending
/// record in the trial phase, snapshot taken, state changed, pointer maybe
/// switched.
fn interrupted_during_trial(f: &mut Fixture, pointer_switched: bool, committed: bool) {
    std::fs::create_dir_all(f.paths().snapshots()).unwrap();
    std::fs::create_dir_all(f.paths().trial_dir("u1")).unwrap();
    DbLock::try_acquire(&f.state_dir.join("state.sqlite"))
        .unwrap()
        .snapshot(&f.paths().snapshot("u1"))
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
        std::fs::write(f.paths().trial_dir("u1").join(COMMIT_FILE), b"u1").unwrap();
    }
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
    };
    save_record(&f.paths().pending(), &record).unwrap();
}

#[test]
fn recovery_rolls_back_an_uncommitted_trial() {
    let mut f = Fixture::new();
    interrupted_during_trial(&mut f, true, false);
    let record = recover(&f.root, &mut f.host, Duration::from_secs(90))
        .unwrap()
        .unwrap();
    assert!(matches!(record.phase, Phase::RolledBack { .. }));
    assert_eq!(f.current(), v("0.1.0"));
    assert_eq!(f.events(), 1);
    assert_eq!(pending(&f.root).unwrap(), None);
    assert_eq!(last_update(&f.root).unwrap(), Some(record));
}

#[test]
fn recovery_keeps_a_committed_update() {
    let mut f = Fixture::new();
    interrupted_during_trial(&mut f, true, true);
    let record = recover(&f.root, &mut f.host, Duration::from_secs(90))
        .unwrap()
        .unwrap();
    assert_eq!(record.phase, Phase::Committed);
    assert_eq!(f.current(), v("0.2.0"));
    assert_eq!(f.events(), 2);
}

#[test]
fn recovery_waits_for_a_live_trial_instead_of_restoring_under_it() {
    let mut f = Fixture::new();
    interrupted_during_trial(&mut f, false, false);
    f.host.foreign_exits.insert(777, false);
    // The live trial holds the database lock.
    let _trial = hold_lock(&f.state_dir.join("state.sqlite.lock"));
    assert!(matches!(
        recover(&f.root, &mut f.host, Duration::from_secs(90)),
        Err(ApplyError::InFlight(_))
    ));
    assert!(pending(&f.root).unwrap().is_some());
    assert_eq!(f.events(), 2, "nothing restored under a live daemon");
}

#[test]
fn recovery_with_nothing_pending_does_nothing() {
    let mut f = Fixture::new();
    assert_eq!(
        recover(&f.root, &mut f.host, Duration::from_secs(1)).unwrap(),
        None
    );
}

// ---- Review findings: each test reproduces one bug first. ----

/// Hold an exclusive lock on `path` as another process would.
fn hold_lock(path: &Path) -> std::fs::File {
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
    assert!(matches!(
        f.apply().unwrap(),
        ApplyOutcome::RolledBack { .. }
    ));
    // The user keeps working on the old version.
    {
        let mut store = Store::open(&f.state_dir.join("state.sqlite")).unwrap();
        store
            .append(Timestamp::from_millis(2), &[created(2)])
            .unwrap();
    }
    assert_eq!(f.events(), 2);
    // The same update is retried and fails again: the work stays.
    assert!(matches!(
        f.apply().unwrap(),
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
fn recovery_never_repeats_a_finished_rollback() {
    let mut f = Fixture::new();
    interrupted_during_trial(&mut f, false, false);
    // The updater restored, recorded the rollback as final, restarted the
    // old daemon, then died before moving the record. The user works on.
    let mut record = pending(&f.root).unwrap().unwrap();
    record.phase = Phase::RolledBack {
        reason: "trial failed".into(),
    };
    save_record(&f.paths().pending(), &record).unwrap();
    assert_eq!(f.events(), 2);

    let recovered = recover(&f.root, &mut f.host, Duration::from_secs(1))
        .unwrap()
        .unwrap();

    assert!(matches!(recovered.phase, Phase::RolledBack { .. }));
    assert_eq!(f.events(), 2, "recover restored the snapshot again");
    assert_eq!(pending(&f.root).unwrap(), None);
}

#[test]
fn recovery_refuses_while_another_updater_runs() {
    let mut f = Fixture::new();
    interrupted_during_trial(&mut f, false, false);
    let _held = hold_lock(&f.root.updates_dir().join("update.lock"));
    assert!(matches!(
        recover(&f.root, &mut f.host, Duration::from_secs(1)),
        Err(ApplyError::Busy)
    ));
    assert_eq!(f.events(), 2);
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
fn recovery_does_not_trust_an_exited_pid_while_the_state_is_held() {
    let mut f = Fixture::new();
    interrupted_during_trial(&mut f, false, false);
    // The trial's PID was reused (or never recorded), so waiting for it
    // proves nothing; the trial still holds the state.
    f.host.foreign_exits.insert(777, true);
    let _trial = hold_lock(&f.state_dir.join("state.sqlite.lock"));
    assert!(matches!(
        recover(&f.root, &mut f.host, Duration::from_secs(2)),
        Err(ApplyError::InFlight(_))
    ));
    assert_eq!(f.events(), 2, "restored under a live trial");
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
        oneiric_store::update_fence(&f.state_dir.join("state.sqlite"))
            .unwrap()
            .as_deref(),
        Some("u1"),
        "the fence keeps other daemons off the half-restored state"
    );

    // Once the obstacle is gone, recovery finishes the rollback.
    std::fs::remove_dir_all(&blocker).unwrap();
    let record = recover(&f.root, &mut f.host, Duration::from_secs(1))
        .unwrap()
        .unwrap();
    assert!(matches!(record.phase, Phase::RolledBack { .. }));
    assert_eq!(f.events(), 1);
    assert_eq!(
        oneiric_store::update_fence(&f.state_dir.join("state.sqlite")).unwrap(),
        None
    );
}

#[test]
fn a_committed_update_lifts_the_fence() {
    let mut f = Fixture::new();
    f.apply().unwrap();
    assert_eq!(
        oneiric_store::update_fence(&f.state_dir.join("state.sqlite")).unwrap(),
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
