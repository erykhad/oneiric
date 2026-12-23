//! A whole update with real binaries in a temporary install root: the real
//! `oneiricd` as both the old and the new version, and the real apply logic
//! with real processes.
//!
//! These tests assert `oneiric-update`'s apply and recover behaviour. They
//! live in `oneiric-server` because Cargo sets `CARGO_BIN_EXE_oneiricd` only
//! for this package's tests (AGENTS.md, Tests).

// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use oneiric_core::{Event, ThreadId, Timestamp};
use oneiric_install::custody::{RealTime, Wait};
use oneiric_install::launch::DaemonLaunch;
use oneiric_process::{Child, Output, Spawn};
use oneiric_store::Store;
use oneiric_update::apply::{
    self, ApplyError, ApplyOutcome, ApplyRequest, FreeSpace, Host, RecoverOptions, Recovered,
    SystemHost,
};
use oneiric_update::journal::{self, Phase, Snapshot, UpdatePaths, UpdateRecord};
use oneiric_update::layout::{APP, DAEMON, InstallRoot, UPDATER, exe};
use semver::Version;

const DAEMON_BIN: &str = env!("CARGO_BIN_EXE_oneiricd");

/// The real host, except that processes it would leave running are handed
/// to the test (which started them through it) and stopped at the end.
#[derive(Default)]
struct KeepingHost {
    kept: Vec<Child>,
    /// Where trials report ready instead of their trial directory, if set.
    trial_reports_to: Option<PathBuf>,
}

impl KeepingHost {
    /// A host whose trials never report ready where the updater looks, so
    /// every trial fails, however fast the machine. A short `ready_timeout`
    /// alone does not do that: a trial can get ready before the updater's
    /// first look (about 100 ms after it is started here), and a ready
    /// trial is committed.
    fn with_trials_never_ready(decoy: PathBuf) -> Self {
        Self {
            kept: Vec::new(),
            trial_reports_to: Some(decoy),
        }
    }
}

impl Host for KeepingHost {
    type Child = Child;

    fn wait_for_exit(&mut self, pid: u32, timeout: Duration) -> std::io::Result<bool> {
        SystemHost.wait_for_exit(pid, timeout)
    }

    fn spawn_daemon(&mut self, program: &Path, launch: &DaemonLaunch) -> std::io::Result<Child> {
        let mut launch = launch.clone();
        if let (Some(decoy), Some(trial)) = (&self.trial_reports_to, &mut launch.trial) {
            std::fs::create_dir_all(decoy)?;
            trial.dir.clone_from(decoy);
        }
        SystemHost.spawn_daemon(program, &launch)
    }

    fn pid(&self, child: &Child) -> u32 {
        child.pid()
    }

    fn has_exited(&mut self, child: &mut Child) -> std::io::Result<bool> {
        child.has_exited()
    }

    fn kill(&mut self, child: Child) -> std::io::Result<()> {
        child.kill()
    }

    fn detach(&mut self, child: Child) {
        self.kept.push(child);
    }

    fn available_space(&self, dir: &Path) -> std::io::Result<Option<FreeSpace>> {
        SystemHost.available_space(dir)
    }

    fn state_footprint(&self, db: &Path) -> u64 {
        SystemHost.state_footprint(db)
    }
}

impl Wait for KeepingHost {
    fn now(&self) -> Instant {
        RealTime.now()
    }

    fn sleep(&mut self, duration: Duration) {
        RealTime.sleep(duration);
    }
}

impl Drop for KeepingHost {
    fn drop(&mut self) {
        for child in self.kept.drain(..) {
            let _ = child.kill();
        }
    }
}

fn v(text: &str) -> Version {
    text.parse().unwrap()
}

/// A version directory holding the real daemon; the app and the updater are
/// placeholders this test never starts.
fn install(root: &InstallRoot, version: &str) {
    let version = v(version);
    std::fs::create_dir_all(root.version_dir(&version)).unwrap();
    std::fs::copy(DAEMON_BIN, root.program(&version, DAEMON)).unwrap();
    for name in [APP, UPDATER] {
        std::fs::write(root.version_dir(&version).join(exe(name)), name).unwrap();
    }
}

fn free_port() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().to_string()
}

/// Generous upper bounds: a loaded CI runner can take long to start a
/// process; on a quiet machine each wait ends in well under a second.
const PATIENCE: Duration = Duration::from_secs(120);

/// Whether an HTTP server answers on `addr` within [`PATIENCE`].
fn answers(addr: &str) -> bool {
    let deadline = Instant::now() + PATIENCE;
    while Instant::now() < deadline {
        if let Ok(mut stream) = TcpStream::connect(addr) {
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let _ = stream.write_all(
                b"GET /nothing HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
            );
            let mut buf = [0u8; 16];
            if let Ok(n) = stream.read(&mut buf)
                && buf[..n].starts_with(b"HTTP/1.1")
            {
                return true;
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

struct Setup {
    dir: tempfile::TempDir,
    root: InstallRoot,
    state_dir: PathBuf,
    config_dir: PathBuf,
    listen: String,
    old: Option<Child>,
}

/// 0.1.0 installed, current and running on a fixed port; 0.2.0 staged.
fn setup() -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let root = InstallRoot::new(dir.path().join("oneiric"));
    install(&root, "0.1.0");
    install(&root, "0.2.0");
    root.activate(&v("0.1.0")).unwrap();
    let state_dir = dir.path().join("state");
    // Installed daemons would read the user's own settings by default.
    let config_dir = dir.path().join("config");
    let listen = free_port();
    let old = Spawn::background(root.program(&v("0.1.0"), DAEMON))
        .args([
            "--state-dir",
            state_dir.to_str().unwrap(),
            "--config-dir",
            config_dir.to_str().unwrap(),
            "--listen",
            &listen,
        ])
        .output(Output::AppendTo(dir.path().join("old.log")))
        .start()
        .unwrap();
    assert!(answers(&listen), "the old daemon never came up");
    Setup {
        dir,
        root,
        state_dir,
        config_dir,
        listen,
        old: Some(old),
    }
}

impl Setup {
    /// A host whose trials never report ready (see
    /// [`KeepingHost::with_trials_never_ready`]).
    fn host_with_trials_never_ready(&self) -> KeepingHost {
        KeepingHost::with_trials_never_ready(self.dir.path().join("unwatched-trial"))
    }

    fn request(&self, old_pid: u32) -> ApplyRequest {
        ApplyRequest {
            update_id: "e2e".into(),
            to: v("0.2.0"),
            old_daemon_pid: Some(old_pid),
            state_dir: self.state_dir.clone(),
            config_dir: Some(self.config_dir.clone()),
            listen: Some(self.listen.clone()),
            exit_timeout: PATIENCE,
            ready_timeout: Some(PATIENCE),
            report: None,
        }
    }

    /// Stop the old daemon shortly after the updater starts waiting for it,
    /// as the daemon itself will once it hands over to the updater.
    fn stop_old_daemon_soon(&mut self) -> (u32, std::thread::JoinHandle<()>) {
        let old = self.old.take().unwrap();
        let pid = old.pid();
        let stopper = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            old.kill().unwrap();
        });
        (pid, stopper)
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        if let Some(old) = self.old.take() {
            let _ = old.kill();
        }
    }
}

#[test]
fn an_update_switches_to_the_new_daemon_on_the_same_port() {
    let mut setup = setup();
    let (old_pid, stopper) = setup.stop_old_daemon_soon();
    let mut host = KeepingHost::default();

    let outcome = apply::apply(&setup.root, &mut host, &setup.request(old_pid)).unwrap();
    stopper.join().unwrap();

    let ApplyOutcome::Committed { daemon_pid } = outcome else {
        panic!("expected a commit, got {outcome:?}");
    };
    assert_eq!(host.kept.len(), 1);
    assert_eq!(host.kept[0].pid(), daemon_pid);
    assert_ne!(daemon_pid, old_pid);
    assert_eq!(
        setup.root.read_pointer().unwrap().unwrap().current,
        v("0.2.0")
    );
    assert!(answers(&setup.listen), "the new daemon does not answer");
    let record = journal::last_update(&setup.root).unwrap().unwrap();
    assert_eq!(record.phase, Phase::Committed);
    let Snapshot::Taken { path } = record.snapshot else {
        panic!("no snapshot recorded: {:?}", record.snapshot);
    };
    assert!(path.exists());
}

#[test]
fn a_failed_trial_restarts_the_old_version() {
    let mut setup = setup();
    let (old_pid, stopper) = setup.stop_old_daemon_soon();
    // The trial never reports ready where the updater looks, so it times
    // out and is killed.
    let mut host = setup.host_with_trials_never_ready();
    let mut request = setup.request(old_pid);
    request.ready_timeout = Some(Duration::ZERO);

    let outcome = apply::apply(&setup.root, &mut host, &request).unwrap();
    stopper.join().unwrap();

    let ApplyOutcome::RolledBack {
        restarted_pid: Some(restarted),
        ..
    } = outcome
    else {
        panic!("expected a rollback with a restart, got {outcome:?}");
    };
    assert_eq!(host.kept.len(), 1);
    assert_eq!(host.kept[0].pid(), restarted);
    assert_eq!(
        setup.root.read_pointer().unwrap().unwrap().current,
        v("0.1.0")
    );
    assert!(answers(&setup.listen), "the old version did not come back");
    let record = journal::last_update(&setup.root).unwrap().unwrap();
    assert!(matches!(record.phase, Phase::RolledBack { .. }));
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

fn events(state_dir: &Path) -> u64 {
    Store::open(&state_dir.join("state.sqlite"))
        .unwrap()
        .latest_seq()
        .unwrap()
}

/// Stop the old daemon now and return its (dead) PID.
fn stop_old_daemon_now(setup: &mut Setup) -> u32 {
    let old = setup.old.take().unwrap();
    let pid = old.pid();
    old.kill().unwrap();
    pid
}

/// Review finding 1: a snapshot that fails must never cost the database.
#[test]
fn a_failed_snapshot_keeps_the_database_and_restarts_the_old_version() {
    let mut setup = setup();
    let old_pid = stop_old_daemon_now(&mut setup);
    let db = setup.state_dir.join("state.sqlite");
    for side in ["state.sqlite-wal", "state.sqlite-shm"] {
        let _ = std::fs::remove_file(setup.state_dir.join(side));
    }
    // A file SQLite cannot copy, standing in for any snapshot failure.
    std::fs::write(&db, b"the user's data, unreadable today").unwrap();
    let mut host = KeepingHost::default();

    let outcome = apply::apply(&setup.root, &mut host, &setup.request(old_pid)).unwrap();

    let ApplyOutcome::Aborted { restarted_pid, .. } = outcome else {
        panic!("expected an abort, got {outcome:?}");
    };
    assert!(restarted_pid.is_some(), "the old version was not restarted");
    assert_eq!(
        std::fs::read(&db).unwrap(),
        b"the user's data, unreadable today"
    );
    assert_eq!(
        setup.root.read_pointer().unwrap().unwrap().current,
        v("0.1.0")
    );
}

/// Review finding 2: retrying an update id after a finished rollback must
/// not restore the first attempt's snapshot over later work.
#[test]
fn retrying_after_a_rollback_keeps_work_done_in_between() {
    let mut setup = setup();
    let old_pid = stop_old_daemon_now(&mut setup);
    // Both runs' trials time out and are killed.
    let mut host = setup.host_with_trials_never_ready();
    let mut request = setup.request(old_pid);
    request.ready_timeout = Some(Duration::ZERO);
    let outcome = apply::apply(&setup.root, &mut host, &request).unwrap();
    assert!(
        matches!(outcome, ApplyOutcome::RolledBack { .. }),
        "the first run: expected a rollback, got {outcome:?}"
    );
    // The restarted old version runs; the user works; it stops again.
    for child in host.kept.drain(..) {
        child.kill().unwrap();
    }
    let before = events(&setup.state_dir);
    Store::open(&setup.state_dir.join("state.sqlite"))
        .unwrap()
        .append(Timestamp::from_millis(5), &[created(5)])
        .unwrap();

    request.old_daemon_pid = None;
    let outcome = apply::apply(&setup.root, &mut host, &request).unwrap();
    assert!(
        matches!(outcome, ApplyOutcome::RolledBack { .. }),
        "the retry: expected a rollback, got {outcome:?}"
    );
    assert_eq!(events(&setup.state_dir), before + 1, "the work was lost");
}

/// Review finding 3: daemons run in their version directory, so a relative
/// state directory would point the trial at another database.
#[test]
fn a_relative_state_dir_is_refused() {
    let setup = setup();
    let mut host = KeepingHost::default();
    let mut request = setup.request(0);
    request.old_daemon_pid = None;
    request.state_dir = PathBuf::from("state");
    assert!(matches!(
        apply::apply(&setup.root, &mut host, &request),
        Err(ApplyError::RelativePath(_))
    ));
    assert!(host.kept.is_empty());
}

/// Review finding 6: without a PID to wait for, a running daemon still
/// keeps the trial off its database.
#[test]
fn an_update_without_a_pid_aborts_while_the_daemon_runs() {
    let setup = setup();
    let mut host = KeepingHost::default();
    let mut request = setup.request(0);
    request.old_daemon_pid = None;
    request.exit_timeout = Duration::from_secs(1);
    let outcome = apply::apply(&setup.root, &mut host, &request).unwrap();
    assert!(
        matches!(outcome, ApplyOutcome::Aborted { .. }),
        "{outcome:?}"
    );
    assert!(host.kept.is_empty());
    assert!(answers(&setup.listen), "the running daemon was disturbed");
    assert_eq!(
        setup.root.read_pointer().unwrap().unwrap().current,
        v("0.1.0")
    );
}

/// Re-review finding 4: the trial's gate holds until the engine has
/// replayed the log. A version that cannot read the log is rolled back,
/// not committed and then left dead.
#[test]
fn a_version_that_cannot_replay_the_log_is_rolled_back() {
    let mut setup = setup();
    let old_pid = stop_old_daemon_now(&mut setup);
    oneiric_store::testing::append_undecodable_event(&setup.state_dir.join("state.sqlite"))
        .unwrap();
    let mut host = KeepingHost::default();

    let outcome = apply::apply(&setup.root, &mut host, &setup.request(old_pid)).unwrap();

    let ApplyOutcome::RolledBack { reason, .. } = outcome else {
        panic!("expected a rollback, got {outcome:?}");
    };
    assert!(reason.contains("exited before it was ready"), "{reason}");
    assert_eq!(
        setup.root.read_pointer().unwrap().unwrap().current,
        v("0.1.0")
    );
}

/// Re-check finding 2: a migration can leave reads working and break every
/// append. The trial must prove it can write before it reports ready, or
/// such a version is committed and then fails every command.
#[test]
fn a_version_that_cannot_append_is_rolled_back() {
    let mut setup = setup();
    let old_pid = stop_old_daemon_now(&mut setup);
    oneiric_store::testing::refuse_appends(&setup.state_dir.join("state.sqlite")).unwrap();
    let mut host = KeepingHost::default();

    let outcome = apply::apply(&setup.root, &mut host, &setup.request(old_pid)).unwrap();

    let ApplyOutcome::RolledBack { reason, .. } = outcome else {
        panic!("expected a rollback, got {outcome:?}");
    };
    assert!(reason.contains("exited before it was ready"), "{reason}");
    assert_eq!(
        setup.root.read_pointer().unwrap().unwrap().current,
        v("0.1.0")
    );
}

/// Start a normal daemon of `version` and say whether it serves.
fn normal_daemon_serves(setup: &Setup, version: &str, log: &str) -> (Child, bool) {
    let child = Spawn::background(setup.root.program(&v(version), DAEMON))
        .args([
            "--state-dir",
            setup.state_dir.to_str().unwrap(),
            "--config-dir",
            setup.config_dir.to_str().unwrap(),
            "--listen",
            &setup.listen,
        ])
        .output(Output::AppendTo(setup.state_dir.join(log)))
        .start()
        .unwrap();
    let serves = answers(&setup.listen);
    (child, serves)
}

/// Re-review finding 1: an updater that died after recording the snapshot
/// but before fencing the state (as an earlier build could) left nothing
/// to stop a normal daemon. The user's work since must survive `recover`.
#[test]
fn work_done_after_a_crash_before_the_fence_survives_recovery() {
    let mut setup = setup();
    stop_old_daemon_now(&mut setup);
    let db = setup.state_dir.join("state.sqlite");
    let paths = UpdatePaths::new(&setup.root);
    std::fs::create_dir_all(paths.snapshots()).unwrap();
    oneiric_store::snapshot(
        &oneiric_install::custody::DbLock::try_acquire(&db).unwrap(),
        &paths.snapshot("u1"),
    )
    .unwrap();
    let record = UpdateRecord {
        id: "u1".into(),
        from: v("0.1.0"),
        from_previous: None,
        to: v("0.2.0"),
        state_db: db.clone(),
        snapshot: Snapshot::Taken {
            path: paths.snapshot("u1"),
        },
        phase: Phase::Snapshotted,
        run: "run-1".into(),
    };
    journal::testing::leave_pending(&setup.root, &record).unwrap();

    // The user starts oneiric again; nothing fences the state.
    let (daemon, serves) = normal_daemon_serves(&setup, "0.1.0", "again.log");
    daemon.kill().unwrap();
    assert!(serves);
    let before = events(&setup.state_dir);
    Store::open(&db)
        .unwrap()
        .append(Timestamp::from_millis(7), &[created(7)])
        .unwrap();

    let options = RecoverOptions {
        trial_timeout: Some(PATIENCE),
        state_db: Some(db),
        abandon: false,
    };
    let recovered = apply::recover(&setup.root, &mut SystemHost, &options).unwrap();

    assert!(
        matches!(&recovered, Recovered::Finished(r) if matches!(r.phase, Phase::Aborted { .. })),
        "{recovered:?}"
    );
    assert_eq!(events(&setup.state_dir), before + 1, "the work was lost");
    let (daemon, serves) = normal_daemon_serves(&setup, "0.1.0", "after.log");
    daemon.kill().unwrap();
    assert!(serves, "the daemon does not start after recovery");
}

/// Re-review finding 3: reusing the id of a committed update would let
/// `recover` trust that update's commit file for a later one.
#[test]
fn the_id_of_a_committed_update_cannot_be_used_again() {
    let mut setup = setup();
    let old_pid = stop_old_daemon_now(&mut setup);
    let mut host = KeepingHost::default();
    let outcome = apply::apply(&setup.root, &mut host, &setup.request(old_pid)).unwrap();
    assert!(matches!(outcome, ApplyOutcome::Committed { .. }));
    install(&setup.root, "0.3.0");
    let new_pid = host.kept[0].pid();
    let mut request = setup.request(new_pid);
    request.to = v("0.3.0");
    request.exit_timeout = Duration::from_secs(1);

    let err = apply::apply(&setup.root, &mut host, &request).unwrap_err();

    assert!(
        matches!(&err, ApplyError::IdUsed(id) if id == "e2e"),
        "{err}"
    );
    assert!(answers(&setup.listen), "the committed daemon was disturbed");
    assert_eq!(
        setup.root.read_pointer().unwrap().unwrap().current,
        v("0.2.0")
    );
}
