//! A daemon that updates itself, with nothing faked but the release: the
//! real `oneiricd` installed in a temporary root, a signed release on a
//! local server, and the real updater, which it runs to check, stage and
//! take over (`examples/test-updater.rs`: it trusts the test key). A client
//! asks for everything over the protocol, as the app does.
//!
//! Every process ends with the test: the daemon runs in a job of its own
//! that does not let anything it starts leave.

// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use oneiric_client::{Client, Incoming, Reply, Resume};
use oneiric_core::{Event, ThreadId, Timestamp};
use oneiric_install::custody::{DbLock, Fencing as _, UpdateFence, read_fence};
use oneiric_process::{ProcessTree, Spawn, resolve_program};
use oneiric_protocol::git::WireGitAction;
use oneiric_protocol::updates::{WireUpdate, WireUpdateState};
use oneiric_protocol::{ProjectId, ServerMessage, WireCommand};
use oneiric_store::Store;
use oneiric_update::journal::{self, Phase, Snapshot, UpdatePaths, UpdateRecord};
use oneiric_update::layout::{APP, DAEMON, InstallRoot, UPDATER, exe};
use oneiric_update::manifest::current_target;
use oneiric_update::release::{ReleaseFile, ReleaseInfo, build_manifest};
use semver::Version;

use crate::release_server::{TestServer, sign};

const DAEMON_BIN: &str = env!("CARGO_BIN_EXE_oneiricd");
const PATIENCE: Duration = Duration::from_secs(90);

/// The updater Cargo built next to the daemon.
fn test_updater() -> PathBuf {
    let target = Path::new(DAEMON_BIN).parent().unwrap();
    let path = target.join("examples").join(exe("test-updater"));
    assert!(
        path.is_file(),
        "{} is missing: run the crate's tests without --test, so its examples are built",
        path.display()
    );
    path
}

/// Put the program `from` at `to`, by a link where that works: a copy is a
/// new file, which the system's virus scanner reads first.
fn link(from: &Path, to: &Path) {
    if std::fs::hard_link(from, to).is_err() {
        std::fs::copy(from, to).unwrap();
    }
}

fn v(text: &str) -> Version {
    text.parse().unwrap()
}

/// An install root with 0.1.0 current, and a release server.
struct Install {
    dir: tempfile::TempDir,
    root: InstallRoot,
    server: TestServer,
}

impl Install {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = InstallRoot::new(dir.path().join("oneiric"));
        let install = Self {
            dir,
            root,
            server: TestServer::start(),
        };
        install.put("0.1.0", Path::new(DAEMON_BIN));
        install.root.activate(&v("0.1.0")).unwrap();
        // Nothing is checked before a client asks.
        std::fs::create_dir_all(install.config_dir()).unwrap();
        std::fs::write(
            install.config_dir().join("settings.json"),
            r#"{"updates":{"auto":false}}"#,
        )
        .unwrap();
        install
    }

    fn put(&self, version: &str, daemon: &Path) {
        let version = v(version);
        std::fs::create_dir_all(self.root.version_dir(&version)).unwrap();
        link(daemon, &self.root.program(&version, DAEMON));
        link(&test_updater(), &self.root.program(&version, UPDATER));
        std::fs::write(self.root.program(&version, APP), "the app").unwrap();
    }

    fn state_dir(&self) -> PathBuf {
        self.dir.path().join("state")
    }

    fn config_dir(&self) -> PathBuf {
        self.dir.path().join("config")
    }

    /// Publish `version`, whose daemon is the program at `daemon`.
    fn publish(&self, version: &str, daemon: &Path) {
        let name = format!("oneiric-{version}-{}.zip", current_target());
        let path = self.dir.path().join(&name);
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        // Programs built for tests are large, and nobody waits for them.
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        let updater = std::fs::read(test_updater()).unwrap();
        for (program, bytes) in [
            (DAEMON, std::fs::read(daemon).unwrap()),
            (UPDATER, updater),
            (APP, b"the new app".to_vec()),
        ] {
            zip.start_file(exe(program), options).unwrap();
            zip.write_all(&bytes).unwrap();
        }
        zip.finish().unwrap();
        let mut manifest = build_manifest(
            &ReleaseInfo {
                channel: "stable".into(),
                version: v(version),
                released_at: SystemTime::now(),
                valid_for: Duration::from_secs(86_400),
                min_upgrade_from: v("0.1.0"),
                rollout: 1.0,
                notes_url: None,
                base_url: "https://placeholder.invalid".into(),
            },
            &[ReleaseFile {
                path: path.clone(),
                target: current_target(),
            }],
        )
        .unwrap();
        // build_manifest insists on https; point the entry at the server.
        let download = format!("/{name}");
        manifest.files[0].url = self.server.url(&download);
        let manifest = manifest.to_json().into_bytes();
        self.server
            .serve("/manifest-stable.json.minisig", sign(&manifest));
        self.server.serve("/manifest-stable.json", manifest);
        self.server.serve(&download, std::fs::read(&path).unwrap());
    }

    /// Start 0.1.0's daemon as a user would, on a port of its own.
    fn start(&self) -> Running {
        let listen = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().to_string()
        };
        let mut tree = Spawn::background(self.root.program(&v("0.1.0"), DAEMON))
            .args([
                "--state-dir",
                self.state_dir().to_str().unwrap(),
                "--config-dir",
                self.config_dir().to_str().unwrap(),
                "--listen",
                &listen,
                "--log-file",
                self.dir.path().join("oneiricd.log").to_str().unwrap(),
            ])
            .env(
                "ONEIRIC_TEST_MANIFEST_URL",
                self.server.url("/manifest-stable.json"),
            )
            .start_tree()
            .unwrap();
        drop(tree.take_stdin());
        Running {
            url: format!("ws://{listen}/ws"),
            tree,
        }
    }

    fn current(&self) -> Version {
        self.root.read_pointer().unwrap().unwrap().current
    }
}

/// The daemon this test started, and whatever it started in turn.
struct Running {
    url: String,
    tree: ProcessTree,
}

impl Running {
    /// A client, once a daemon answers at the address, and the first thing
    /// it says of its updates.
    async fn connect(&self) -> (Client<()>, WireUpdate) {
        let deadline = tokio::time::Instant::now() + PATIENCE;
        loop {
            let connecting = Client::connect(&self.url, "test", Resume::LiveOnly);
            let connected = tokio::time::timeout(Duration::from_secs(5), connecting).await;
            if let Ok(Ok((mut client, _))) = connected {
                client.watch_updates().await.unwrap();
                let update = until(&mut client, |_| true).await;
                return (client, update);
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "no daemon answers at {}",
                self.url
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

async fn until(client: &mut Client<()>, done: impl Fn(&WireUpdateState) -> bool) -> WireUpdate {
    let wait = async {
        loop {
            match client.next_message().await.unwrap() {
                Incoming::Message(ServerMessage::Update(update)) if done(&update.state) => {
                    return update;
                }
                Incoming::Message(ServerMessage::Update(update)) => {
                    assert!(
                        !matches!(update.state, WireUpdateState::CheckFailed { .. }),
                        "{update:?}"
                    );
                }
                _ => {}
            }
        }
    };
    tokio::time::timeout(PATIENCE, wait)
        .await
        .expect("the update never got there")
}

/// Check for, then ask for, 0.2.0, until the daemon has said good bye.
async fn update(client: &mut Client<()>) {
    client.check_for_updates().await.unwrap();
    let ready = WireUpdateState::Ready {
        version: "0.2.0".into(),
    };
    until(client, |state| *state == ready).await;
    client.install_update(true, ()).await.unwrap();
    let mut accepted = false;
    loop {
        match client.next_message().await {
            Ok(Incoming::Reply((), reply)) => {
                assert_eq!(reply, Reply::Accepted);
                accepted = true;
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    assert!(accepted, "the daemon went without a word");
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

/// One thread in the state, as the user left it.
fn with_a_thread(install: &Install) {
    std::fs::create_dir_all(install.state_dir()).unwrap();
    Store::open(&install.state_dir().join("state.sqlite"))
        .unwrap()
        .append(Timestamp::from_millis(1), &[created(1)])
        .unwrap();
}

async fn threads(running: &Running) -> usize {
    let (mut client, _) = Client::<()>::connect(&running.url, "test", Resume::FromStart)
        .await
        .unwrap();
    loop {
        if let Incoming::Message(ServerMessage::Snapshot { threads, .. }) =
            client.next_message().await.unwrap()
        {
            return threads.len();
        }
    }
}

#[tokio::test]
async fn a_daemon_replaces_itself_with_a_signed_release() {
    let install = Install::new();
    with_a_thread(&install);
    install.publish("0.2.0", Path::new(DAEMON_BIN));
    let running = install.start();
    let (mut client, first) = running.connect().await;
    assert_eq!(first.version, "0.1.0");
    assert_eq!(install.server.hits("/manifest-stable.json"), 0);

    update(&mut client).await;

    // The new daemon answers at the same address, on the same state.
    let (_client, update) = running.connect().await;
    assert_eq!(update.version, "0.2.0");
    assert_eq!(threads(&running).await, 1);
    assert_eq!(install.current(), v("0.2.0"));
    let left: Vec<_> = std::fs::read_dir(install.root.updates_dir())
        .unwrap()
        .filter_map(|entry| entry.unwrap().file_name().into_string().ok())
        .filter(|name| name.starts_with("handover"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

/// The user updates over a commit whose hook hangs: the daemon does not
/// wait for it, so there is one again.
#[tokio::test]
async fn a_git_action_that_hangs_does_not_keep_the_update_waiting() {
    let install = Install::new();
    install.publish("0.2.0", Path::new(DAEMON_BIN));
    let root = install.dir.path().join("app");
    std::fs::create_dir_all(&root).unwrap();
    let git = |args: &[&str]| {
        let run = Spawn::background(resolve_program("git").unwrap())
            .current_dir(&root)
            .args(args.iter().copied())
            .run()
            .unwrap();
        assert!(run.success(), "git {args:?}: {run:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["config", "user.email", "test@example.com"]);
    git(&["config", "user.name", "Test"]);
    std::fs::write(root.join("a.txt"), "a").unwrap();
    git(&["add", "."]);
    let hook = root.join(".git").join("hooks").join("pre-commit");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, "#!/bin/sh\necho > started\nsleep 1000\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let running = install.start();
    let (mut client, _) = running.connect().await;
    let project_id = ProjectId::new(1);
    for command in [
        WireCommand::CreateProject {
            root: root.to_str().unwrap().to_owned(),
            name: None,
        },
        WireCommand::CreateThread {
            setup: Default::default(),
            issue: None,
            model: None,
            title: "t".into(),
            project_id: Some(project_id),
        },
        WireCommand::RunGitAction {
            thread_id: oneiric_protocol::ThreadId::new(1),
            action: WireGitAction::Commit,
            message: Some("Add a".into()),
            new_branch: false,
        },
    ] {
        client.send_command(command, ()).await.unwrap();
    }
    let deadline = tokio::time::Instant::now() + PATIENCE;
    while !root.join("started").exists() {
        assert!(tokio::time::Instant::now() < deadline, "no commit began");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    client.check_for_updates().await.unwrap();
    until(&mut client, |state| {
        matches!(state, WireUpdateState::Ready { .. })
    })
    .await;
    client.install_update(false, ()).await.unwrap();
    while client.next_message().await.is_ok() {}

    let (_client, update) = running.connect().await;
    assert_eq!(update.version, "0.2.0");
}

/// The new version does not even start: the old one comes back on the same
/// state, says why, and offers it again only when asked.
#[tokio::test]
async fn a_release_that_does_not_run_brings_the_old_version_back() {
    let install = Install::new();
    with_a_thread(&install);
    let broken = install.dir.path().join("broken");
    std::fs::write(&broken, "not a program").unwrap();
    install.publish("0.2.0", &broken);
    let running = install.start();
    let (mut client, _) = running.connect().await;

    update(&mut client).await;

    let (mut client, mut now) = running.connect().await;
    if now.state == WireUpdateState::Unchecked {
        // It serves before it has looked at the install.
        now = until(&mut client, |state| *state != WireUpdateState::Unchecked).await;
    }
    assert_eq!(now.version, "0.1.0");
    let WireUpdateState::InstallFailed { version, reason } = now.state else {
        panic!("expected a failed install, got {now:?}");
    };
    assert_eq!(version, "0.2.0");
    assert!(reason.contains("starting"), "{reason}");
    assert_eq!(install.current(), v("0.1.0"));
    assert_eq!(threads(&running).await, 1);
    client.check_for_updates().await.unwrap();
    until(&mut client, |state| {
        matches!(state, WireUpdateState::Ready { .. })
    })
    .await;
}

/// Leave 0.2.0 half applied, its trial started, as an updater that was
/// killed then does; `committed` if it had released the trial.
fn leave_half_done(install: &Install, committed: bool) {
    let db = install.state_dir().join("state.sqlite");
    let paths = UpdatePaths::new(&install.root);
    std::fs::create_dir_all(paths.snapshots()).unwrap();
    let lock = DbLock::try_acquire(&db).unwrap();
    oneiric_store::snapshot(&lock, &paths.snapshot("u1")).unwrap();
    lock.raise(&UpdateFence {
        update_id: "u1".into(),
        run: "r1".into(),
        root: install.root.path().to_owned(),
    })
    .unwrap();
    let record = UpdateRecord {
        id: "u1".into(),
        from: v("0.1.0"),
        from_previous: None,
        to: v("0.2.0"),
        state_db: db,
        snapshot: Snapshot::Taken {
            path: paths.snapshot("u1"),
        },
        phase: Phase::Trial { pid: 1 },
        run: "r1".into(),
    };
    journal::testing::leave_pending(&install.root, &record).unwrap();
    if committed {
        let trial = paths.trial_dir("u1");
        std::fs::create_dir_all(&trial).unwrap();
        oneiric_install::trial::TrialDir::new(trial)
            .commit(&"r1".into())
            .unwrap();
    }
}

/// The updater was killed before the switch: the daemon the user starts next
/// has it undone, and runs.
#[tokio::test]
async fn a_half_done_update_is_undone_when_the_daemon_starts() {
    let install = Install::new();
    with_a_thread(&install);
    install.put("0.2.0", Path::new(DAEMON_BIN));
    leave_half_done(&install, false);
    let running = install.start();
    let (mut client, mut now) = running.connect().await;
    if now.state == WireUpdateState::Unchecked {
        now = until(&mut client, |state| *state != WireUpdateState::Unchecked).await;
    }
    assert_eq!(now.version, "0.1.0");
    assert!(
        matches!(&now.state, WireUpdateState::InstallFailed { version, .. } if version == "0.2.0"),
        "{now:?}"
    );
    assert_eq!(threads(&running).await, 1);
    let db = install.state_dir().join("state.sqlite");
    assert_eq!(read_fence(&db).unwrap(), None);
    assert_eq!(journal::pending(&install.root).unwrap(), None);
}

/// Killed after the switch: the update stands, and the daemon started, still
/// the old one, gives its place to the new version's.
#[tokio::test]
async fn an_update_that_had_gone_through_starts_the_new_version_instead() {
    let install = Install::new();
    with_a_thread(&install);
    install.put("0.2.0", Path::new(DAEMON_BIN));
    leave_half_done(&install, true);
    let mut running = install.start();
    let (_client, now) = running.connect().await;
    assert_eq!(now.version, "0.2.0");
    assert_eq!(install.current(), v("0.2.0"));
    assert_eq!(threads(&running).await, 1);
    assert!(
        running.tree.try_wait().unwrap().is_some(),
        "the old daemon is gone"
    );
}
