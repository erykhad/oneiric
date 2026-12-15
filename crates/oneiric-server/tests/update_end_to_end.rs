//! A whole update with real binaries in a temporary install root: the real
//! `oneiricd` as both the old and the new version, and the real apply logic
//! with real processes.

// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used)]

use std::ffi::OsString;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use oneiric_process::{Child, Output, Spawn};
use oneiric_update::apply::{self, ApplyOutcome, ApplyRequest, Host, Phase, SystemHost};
use oneiric_update::layout::{APP, DAEMON, InstallRoot, UPDATER, exe};
use semver::Version;

const DAEMON_BIN: &str = env!("CARGO_BIN_EXE_oneiricd");

/// The real host, except that processes it would leave running are handed
/// to the test (which started them through it) and stopped at the end.
struct KeepingHost {
    kept: Vec<Child>,
}

impl Host for KeepingHost {
    type Child = Child;

    fn wait_for_exit(&mut self, pid: u32, timeout: Duration) -> std::io::Result<bool> {
        SystemHost.wait_for_exit(pid, timeout)
    }

    fn spawn_daemon(
        &mut self,
        program: &Path,
        args: &[OsString],
        log: &Path,
    ) -> std::io::Result<Child> {
        SystemHost.spawn_daemon(program, args, log)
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

    fn now(&self) -> Instant {
        Instant::now()
    }

    fn sleep(&mut self, duration: Duration) {
        std::thread::sleep(duration);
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

/// Whether an HTTP server answers on `addr` within 30 seconds.
fn answers(addr: &str) -> bool {
    let deadline = Instant::now() + Duration::from_secs(30);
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
    _dir: tempfile::TempDir,
    root: InstallRoot,
    state_dir: PathBuf,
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
    let listen = free_port();
    let old = Spawn::background(root.program(&v("0.1.0"), DAEMON))
        .args([
            "--state-dir",
            state_dir.to_str().unwrap(),
            "--listen",
            &listen,
        ])
        .output(Output::AppendTo(dir.path().join("old.log")))
        .start()
        .unwrap();
    assert!(answers(&listen), "the old daemon never came up");
    Setup {
        _dir: dir,
        root,
        state_dir,
        listen,
        old: Some(old),
    }
}

impl Setup {
    fn request(&self, old_pid: u32) -> ApplyRequest {
        ApplyRequest {
            update_id: "e2e".into(),
            to: v("0.2.0"),
            old_daemon_pid: Some(old_pid),
            state_dir: self.state_dir.clone(),
            listen: Some(self.listen.clone()),
            exit_timeout: Duration::from_secs(30),
            ready_timeout: Duration::from_secs(60),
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
    let mut host = KeepingHost { kept: Vec::new() };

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
    let record = apply::last_update(&setup.root).unwrap().unwrap();
    assert_eq!(record.phase, Phase::Committed);
    assert!(record.snapshot.unwrap().exists());
}

#[test]
fn a_failed_trial_restarts_the_old_version() {
    let mut setup = setup();
    let (old_pid, stopper) = setup.stop_old_daemon_soon();
    let mut host = KeepingHost { kept: Vec::new() };
    // No real daemon is ready this fast, so the trial times out and is killed.
    let mut request = setup.request(old_pid);
    request.ready_timeout = Duration::ZERO;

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
    let record = apply::last_update(&setup.root).unwrap().unwrap();
    assert!(matches!(record.phase, Phase::RolledBack { .. }));
}
