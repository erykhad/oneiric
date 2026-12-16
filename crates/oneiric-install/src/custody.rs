//! Custody of a state database: who may use it now, and who may use it
//! next.
//!
//! Two files next to `state.sqlite` carry it, because they last for
//! different lengths of time:
//!
//! - The **database lock** (`state.sqlite.lock`, [`DbLock`]) is an OS file
//!   lock. It names who uses the state *now* and dies with its holder.
//!   Every `oneiricd` holds it for its whole life; the updater holds it
//!   while it snapshots or restores. Holding it proves no daemon uses the
//!   state, whatever PIDs say.
//! - The **update fence** (`state.sqlite.updating`, [`Fence`]) names who may
//!   use the state *next*, and survives the process that set it. An update
//!   raises it before its snapshot, so that in the gap between the updater
//!   letting go of the lock and its trial taking it (daemons start with no
//!   inherited handles, so the lock cannot be handed over) no normal
//!   daemon can start on the state.
//!
//! [`admit`] is the one way a process takes custody, by [`Role`]: a normal
//! daemon is refused while any fence is up; a trial only on a state fenced
//! for its update; the updater simply waits for the lock and reads the
//! fence itself. Lifting a fence that is not exactly one's own needs the
//! lock in hand ([`DbLock::lift`]); a run lifts its own fence with
//! [`lift_own`].
//!
//! Whose a fence is (this run's, an update's still pending in some install
//! root, or nobody's) is the updater's question: answering it means reading
//! update records, which this module never does.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::{TRIAL_LOCK_PATIENCE, write_atomic};

/// How often a wait for the database lock tries again.
const LOCK_POLL: Duration = Duration::from_millis(100);

#[derive(Debug, thiserror::Error)]
pub enum CustodyError {
    #[error("database {} is in use by another process (a running oneiricd or updater)", .0.display())]
    Locked(PathBuf),
    /// A normal daemon met a fence, or a fence was to be raised over
    /// another one.
    #[error("{} is already fenced by {found}", db.display())]
    Fenced { db: PathBuf, found: Fence },
    /// A trial found no fence for its update.
    #[error("{}", not_fenced_for(update_id, found.as_ref()))]
    NotFencedFor {
        update_id: String,
        found: Option<Fence>,
    },
    #[error("{action} {}: {source}", path.display())]
    Io {
        action: &'static str,
        path: PathBuf,
        source: io::Error,
    },
}

fn not_fenced_for(update_id: &str, found: Option<&Fence>) -> String {
    match found {
        Some(fence) => format!(
            "the state is fenced by {fence}, not by update {update_id}; refusing to run as a trial"
        ),
        None => format!(
            "the state is not fenced for update {update_id}; a trial runs only on a state its updater fenced"
        ),
    }
}

fn io_err(action: &'static str, path: &Path) -> impl FnOnce(io::Error) -> CustodyError + use<> {
    let path = path.to_owned();
    move |source| CustodyError::Io {
        action,
        path,
        source,
    }
}

/// The exclusive claim on one database file. Only its holder may open the
/// database for writing, snapshot it, restore it or remove it, raise a
/// fence, or lift a fence that is not its own.
///
/// It is an OS file lock (`LockFileEx` on Windows, `flock` elsewhere) on
/// `<db>.lock`, so it is released when its holder exits or is killed. The
/// lock file is never deleted. On Windows it is opened without delete
/// sharing, so nobody can delete it while it is held (a deleted file would
/// let a second holder lock a new one). Unix cannot prevent the unlink;
/// there a lock is refused if its file lost its path before it was locked,
/// and deleting a held lock file by hand remains a known gap.
#[derive(Debug)]
pub struct DbLock {
    db: PathBuf,
    _file: std::fs::File,
}

impl DbLock {
    /// `state.sqlite.lock` next to `state.sqlite`.
    pub fn lock_path(db: &Path) -> PathBuf {
        sidecar(db, ".lock")
    }

    /// Take the lock, or fail with [`CustodyError::Locked`] at once if
    /// another holder has it. The database's directory must exist.
    ///
    /// This checks no fence: a daemon takes custody through [`admit`].
    pub fn try_acquire(db: &Path) -> Result<Self, CustodyError> {
        let path = Self::lock_path(db);
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        // The standard library lets others delete an open file on Windows;
        // a deleted lock file would let a second daemon lock a new one.
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_SHARE_READ: u32 = 0x1;
            const FILE_SHARE_WRITE: u32 = 0x2;
            options.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
        }
        let file = options.open(&path).map_err(io_err("opening", &path))?;
        match file.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(CustodyError::Locked(db.to_owned()));
            }
            Err(std::fs::TryLockError::Error(err)) => return Err(io_err("locking", &path)(err)),
        }
        // Unix cannot stop the file from being unlinked: a lock on a file
        // that no longer has this path guards nothing. Refuse it; whoever
        // holds the old inode still runs.
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let held = file.metadata().map_err(io_err("inspecting", &path))?;
            match std::fs::metadata(&path) {
                Ok(now) if now.dev() == held.dev() && now.ino() == held.ino() => {}
                _ => return Err(CustodyError::Locked(db.to_owned())),
            }
        }
        Ok(Self {
            db: db.to_owned(),
            _file: file,
        })
    }

    /// The database this lock guards.
    pub fn db(&self) -> &Path {
        &self.db
    }

    /// The fence on the database, read while holding the lock: nobody can
    /// raise another one until it is released.
    pub fn fence(&self) -> Result<Option<Fence>, CustodyError> {
        read_fence(&self.db)
    }

    /// Fence the database for `fence`'s update: until the fence is lifted,
    /// a daemon that is not that update's trial refuses to start on it.
    ///
    /// A fence already there is never replaced unless it is this very one
    /// ([`CustodyError::Fenced`]): it may belong to an update that still
    /// needs it. The fence is written to a temporary file, flushed and
    /// renamed into place, so a crash never leaves a torn one.
    pub fn raise(&self, fence: &UpdateFence) -> Result<(), CustodyError> {
        let wanted = Fence::Update(fence.clone());
        match self.fence()? {
            Some(found) if found != wanted => {
                return Err(CustodyError::Fenced {
                    db: self.db.clone(),
                    found,
                });
            }
            _ => {}
        }
        let path = fence_path(&self.db);
        let json = serde_json::to_vec(fence).map_err(|err| CustodyError::Io {
            action: "encoding",
            path: path.clone(),
            source: io::Error::other(err),
        })?;
        write_atomic(&path, &json).map_err(io_err("writing", &path))?;
        sync_parent(&path);
        Ok(())
    }

    /// Lift the fence if it is still `seen` (read earlier under this lock),
    /// whoever set it. `true` if it was lifted. With the lock held nobody
    /// can raise another fence meanwhile, so `seen` is what is removed.
    pub fn lift(&self, seen: &Fence) -> Result<bool, CustodyError> {
        match self.fence()? {
            Some(now) if now == *seen => {
                remove_fence(&self.db)?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }
}

/// What an update fence (`state.sqlite.updating`) says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fence {
    /// Raised by an update with [`DbLock::raise`].
    Update(UpdateFence),
    /// A fence file that names no update: empty or unreadable (torn by a
    /// crash, or written by hand). It still keeps normal daemons out and
    /// admits no trial.
    Unowned,
}

impl Fence {
    /// The update the fence names, if it names one.
    pub fn update_id(&self) -> Option<&str> {
        match self {
            Self::Update(fence) => Some(&fence.update_id),
            Self::Unowned => None,
        }
    }
}

impl fmt::Display for Fence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Update(fence) => write!(
                f,
                "update {} of the install at {}",
                fence.update_id,
                fence.root.display()
            ),
            Self::Unowned => f.write_str("a fence that names no update"),
        }
    }
}

/// Which run of which update fenced the database, and where its records
/// are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateFence {
    pub update_id: String,
    /// The run of the update (random per run), so a fence an earlier run
    /// of a reused id left is told apart from this run's.
    pub run: String,
    /// The install root whose updater set the fence; its pending record
    /// says whether the update is still in flight.
    pub root: PathBuf,
}

/// `state.sqlite.updating`: present while an update has fenced `db`.
pub fn fence_path(db: &Path) -> PathBuf {
    sidecar(db, ".updating")
}

/// The fence on `db`, if any. Without the database lock this is a
/// moment's reading: decide nothing destructive from it.
pub fn read_fence(db: &Path) -> Result<Option<Fence>, CustodyError> {
    let path = fence_path(db);
    match std::fs::read(&path) {
        Ok(bytes) => Ok(Some(
            serde_json::from_slice(&bytes).map_or(Fence::Unowned, Fence::Update),
        )),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(io_err("reading", &path)(err)),
    }
}

/// Lift the fence on `db` if it is exactly the one run `run` of update
/// `update_id` raised; `true` if it was lifted. Needs no lock: no one else
/// raises a fence with this run's random token, and nobody may replace a
/// fence it does not own. An empty `run` matches nothing.
pub fn lift_own(db: &Path, update_id: &str, run: &str) -> Result<bool, CustodyError> {
    match read_fence(db)? {
        Some(Fence::Update(fence))
            if !run.is_empty() && fence.update_id == update_id && fence.run == run =>
        {
            remove_fence(db)?;
            Ok(true)
        }
        _ => Ok(false),
    }
}

/// How a process waits for the database lock: the real clock, or a test's.
pub trait Wait {
    fn now(&self) -> Instant;
    fn sleep(&mut self, duration: Duration);
}

/// The real clock.
#[derive(Debug, Default, Clone, Copy)]
pub struct RealTime;

impl Wait for RealTime {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn sleep(&mut self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

/// Who wants custody of the state, which decides the rule [`admit`]
/// applies.
#[derive(Debug, Clone, Copy)]
pub enum Role<'a> {
    /// A normal `oneiricd`: refused while any fence is up. The fence is
    /// read before the lock is taken, so a refused daemon never holds the
    /// lock in a trial's way, and again after, because a fence may have
    /// gone up in between. It does not wait for the lock.
    Daemon,
    /// The trial of run `run` of update `update_id`: waits up to
    /// [`TRIAL_LOCK_PATIENCE`] for the lock (a normal daemon started in the
    /// moment before the fence turned it away may hold it), then requires
    /// the fence that run raised.
    Trial { update_id: &'a str, run: &'a str },
    /// The updater: waits up to `patience` for the lock and checks no
    /// fence; it reads and raises fences itself under the lock.
    Updater { patience: Duration },
}

/// Take custody of the database at `db` as `role` (see [`Role`]), waiting
/// on `wait`'s clock. The lock is held until the returned [`DbLock`] is
/// dropped.
///
/// Errors: [`CustodyError::Locked`] once the role's patience is spent,
/// [`CustodyError::Fenced`] for a normal daemon on a fenced state,
/// [`CustodyError::NotFencedFor`] for a trial on a state not fenced for
/// it, [`CustodyError::Io`] if the lock or fence cannot be read.
pub fn admit(db: &Path, role: Role<'_>, wait: &mut impl Wait) -> Result<DbLock, CustodyError> {
    match role {
        Role::Daemon => {
            refuse_if_fenced(db)?;
            let lock = DbLock::try_acquire(db)?;
            refuse_if_fenced(db)?;
            Ok(lock)
        }
        Role::Trial { update_id, run } => {
            let lock = acquire_within(db, TRIAL_LOCK_PATIENCE, wait)?;
            match lock.fence()? {
                Some(Fence::Update(fence)) if fence.update_id == update_id && fence.run == run => {
                    Ok(lock)
                }
                found => Err(CustodyError::NotFencedFor {
                    update_id: update_id.to_owned(),
                    found,
                }),
            }
        }
        Role::Updater { patience } => acquire_within(db, patience, wait),
    }
}

fn refuse_if_fenced(db: &Path) -> Result<(), CustodyError> {
    match read_fence(db)? {
        None => Ok(()),
        Some(found) => Err(CustodyError::Fenced {
            db: db.to_owned(),
            found,
        }),
    }
}

/// Take the lock, waiting up to `patience` for its holder (a daemon that is
/// shutting down, a trial that is giving up) to let go.
fn acquire_within(
    db: &Path,
    patience: Duration,
    wait: &mut impl Wait,
) -> Result<DbLock, CustodyError> {
    let deadline = wait.now() + patience;
    loop {
        match DbLock::try_acquire(db) {
            Err(CustodyError::Locked(_)) if wait.now() < deadline => wait.sleep(LOCK_POLL),
            result => return result,
        }
    }
}

fn remove_fence(db: &Path) -> Result<(), CustodyError> {
    let path = fence_path(db);
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(io_err("removing", &path)(err)),
    }
}

/// `state.sqlite` plus a suffix, e.g. `state.sqlite.lock`.
fn sidecar(db: &Path, suffix: &str) -> PathBuf {
    let mut name = db.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Make a rename durable. On Unix that needs an fsync of the directory; on
/// Windows NTFS journals the rename itself and a directory cannot be opened
/// for flushing without extra flags, so this is a no-op there.
fn sync_parent(path: &Path) {
    #[cfg(unix)]
    if let Some(dir) = path.parent()
        && let Ok(dir) = std::fs::File::open(dir)
    {
        let _ = dir.sync_all();
    }
    #[cfg(not(unix))]
    let _ = path;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A clock that only moves when slept on, with a hook at every sleep.
    struct FakeTime {
        start: Instant,
        elapsed: Duration,
        sleeps: u32,
        on_sleep: Option<Box<dyn FnMut()>>,
    }

    impl FakeTime {
        fn new() -> Self {
            Self {
                start: Instant::now(),
                elapsed: Duration::ZERO,
                sleeps: 0,
                on_sleep: None,
            }
        }
    }

    impl Wait for FakeTime {
        fn now(&self) -> Instant {
            self.start + self.elapsed
        }

        fn sleep(&mut self, duration: Duration) {
            self.sleeps += 1;
            if let Some(hook) = self.on_sleep.as_mut() {
                hook();
            }
            self.elapsed += duration;
        }
    }

    fn db() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("state.sqlite");
        (dir, db)
    }

    fn update(id: &str, run: &str) -> UpdateFence {
        UpdateFence {
            update_id: id.into(),
            run: run.into(),
            root: PathBuf::from(r"C:\oneiric"),
        }
    }

    fn fence(db: &Path, fence: &UpdateFence) {
        DbLock::try_acquire(db).unwrap().raise(fence).unwrap();
    }

    #[test]
    fn only_one_holder_gets_the_lock() {
        let (_dir, db) = db();
        let first = DbLock::try_acquire(&db).unwrap();
        assert!(matches!(
            DbLock::try_acquire(&db),
            Err(CustodyError::Locked(_))
        ));
        drop(first);
        DbLock::try_acquire(&db).unwrap();
    }

    /// Deleting the lock file (by hand, a cleaner, an uninstaller) must not
    /// let a second holder in. Windows can refuse the delete; Unix cannot
    /// (see [`DbLock`]).
    #[cfg(windows)]
    #[test]
    fn a_held_lock_file_cannot_be_deleted() {
        let (_dir, db) = db();
        let held = DbLock::try_acquire(&db).unwrap();
        assert!(
            std::fs::remove_file(DbLock::lock_path(&db)).is_err(),
            "the held lock file was deleted"
        );
        assert!(
            matches!(DbLock::try_acquire(&db), Err(CustodyError::Locked(_))),
            "a second holder got the lock after its file was deleted"
        );
        drop(held);
        DbLock::try_acquire(&db).unwrap();
    }

    #[test]
    fn an_update_fence_is_raised_read_and_lifted() {
        let (_dir, db) = db();
        assert_eq!(read_fence(&db).unwrap(), None);
        let u1 = update("u1", "r1");
        let lock = DbLock::try_acquire(&db).unwrap();
        lock.raise(&u1).unwrap();
        let found = lock.fence().unwrap().unwrap();
        assert_eq!(found, Fence::Update(u1));
        assert_eq!(found.update_id(), Some("u1"));
        assert!(lock.lift(&found).unwrap());
        assert!(!lock.lift(&found).unwrap());
        assert_eq!(read_fence(&db).unwrap(), None);
    }

    /// Re-check finding 1: a fence is never written over another update's;
    /// that update may still need it.
    #[test]
    fn a_fence_is_never_raised_over_another_updates() {
        let (_dir, db) = db();
        let lock = DbLock::try_acquire(&db).unwrap();
        lock.raise(&update("u1", "r1")).unwrap();
        for other in [update("u2", "r2"), update("u1", "r-other")] {
            assert!(matches!(
                lock.raise(&other),
                Err(CustodyError::Fenced { .. })
            ));
        }
        assert_eq!(
            read_fence(&db).unwrap(),
            Some(Fence::Update(update("u1", "r1")))
        );
        // The same run may raise its own fence again.
        lock.raise(&update("u1", "r1")).unwrap();
    }

    #[test]
    fn a_fence_is_lifted_only_when_it_is_the_one_seen() {
        let (_dir, db) = db();
        let lock = DbLock::try_acquire(&db).unwrap();
        lock.raise(&update("u1", "r1")).unwrap();
        assert!(!lock.lift(&Fence::Update(update("u2", "r2"))).unwrap());
        assert!(!lock.lift(&Fence::Unowned).unwrap());
        assert!(read_fence(&db).unwrap().is_some());
    }

    /// Re-check finding 6: a fence torn by a crash mid-write (or written by
    /// hand) names no update, but it is still a fence.
    #[test]
    fn an_empty_or_unreadable_fence_is_unowned() {
        let (_dir, db) = db();
        for text in ["", "u1", "{\"update_id\":\"u1\"}"] {
            std::fs::write(fence_path(&db), text).unwrap();
            assert_eq!(read_fence(&db).unwrap(), Some(Fence::Unowned), "{text:?}");
        }
    }

    #[test]
    fn a_run_lifts_only_its_own_fence() {
        let (_dir, db) = db();
        fence(&db, &update("u1", "r1"));
        assert!(!lift_own(&db, "u1", "r-other").unwrap());
        assert!(!lift_own(&db, "u2", "r1").unwrap());
        assert!(!lift_own(&db, "u1", "").unwrap());
        assert!(read_fence(&db).unwrap().is_some());
        assert!(lift_own(&db, "u1", "r1").unwrap());
        assert_eq!(read_fence(&db).unwrap(), None);
        std::fs::write(fence_path(&db), "").unwrap();
        assert!(!lift_own(&db, "u1", "r1").unwrap(), "lifted a torn fence");
    }

    #[test]
    fn a_daemon_is_admitted_to_an_unfenced_state_and_holds_the_lock() {
        let (_dir, db) = db();
        let lock = admit(&db, Role::Daemon, &mut FakeTime::new()).unwrap();
        assert!(matches!(
            DbLock::try_acquire(&db),
            Err(CustodyError::Locked(_))
        ));
        drop(lock);
    }

    #[test]
    fn a_daemon_is_refused_while_any_fence_is_up() {
        let (_dir, db) = db();
        fence(&db, &update("u1", "r1"));
        let refused = admit(&db, Role::Daemon, &mut FakeTime::new()).unwrap_err();
        assert!(matches!(
            refused,
            CustodyError::Fenced {
                found: Fence::Update(_),
                ..
            }
        ));
        std::fs::write(fence_path(&db), "").unwrap();
        assert!(matches!(
            admit(&db, Role::Daemon, &mut FakeTime::new()),
            Err(CustodyError::Fenced {
                found: Fence::Unowned,
                ..
            })
        ));
        // A refused daemon does not keep the lock.
        DbLock::try_acquire(&db).unwrap();
    }

    #[test]
    fn a_daemon_does_not_wait_for_the_lock() {
        let (_dir, db) = db();
        let _held = DbLock::try_acquire(&db).unwrap();
        let mut time = FakeTime::new();
        assert!(matches!(
            admit(&db, Role::Daemon, &mut time),
            Err(CustodyError::Locked(_))
        ));
        assert_eq!(time.sleeps, 0);
    }

    #[test]
    fn a_trial_is_admitted_only_to_a_state_its_run_fenced() {
        let (_dir, db) = db();
        let trial = Role::Trial {
            update_id: "u1",
            run: "r1",
        };
        assert!(matches!(
            admit(&db, trial, &mut FakeTime::new()),
            Err(CustodyError::NotFencedFor { found: None, .. })
        ));
        fence(&db, &update("u2", "r2"));
        let refused = admit(&db, trial, &mut FakeTime::new()).unwrap_err();
        assert!(matches!(
            refused,
            CustodyError::NotFencedFor { found: Some(_), .. }
        ));
        assert!(
            refused.to_string().contains("not by update u1"),
            "{refused}"
        );
        let lock = DbLock::try_acquire(&db).unwrap();
        lock.lift(&Fence::Update(update("u2", "r2"))).unwrap();
        // An earlier run of the same update raised this one.
        lock.raise(&update("u1", "r0")).unwrap();
        drop(lock);
        assert!(matches!(
            admit(&db, trial, &mut FakeTime::new()),
            Err(CustodyError::NotFencedFor { found: Some(_), .. })
        ));
        let lock = DbLock::try_acquire(&db).unwrap();
        lock.lift(&Fence::Update(update("u1", "r0"))).unwrap();
        lock.raise(&update("u1", "r1")).unwrap();
        drop(lock);
        admit(&db, trial, &mut FakeTime::new()).unwrap();
    }

    /// The gap the fence closes: a daemon that took the lock in the moment
    /// before the fence turned it away lets go, and the trial gets in.
    #[test]
    fn a_trial_waits_for_the_lock_within_its_patience() {
        let (_dir, db) = db();
        fence(&db, &update("u1", "r1"));
        let mut held = Some(DbLock::try_acquire(&db).unwrap());
        let mut time = FakeTime::new();
        time.on_sleep = Some(Box::new(move || {
            held.take();
        }));
        admit(
            &db,
            Role::Trial {
                update_id: "u1",
                run: "r1",
            },
            &mut time,
        )
        .unwrap();
        assert_eq!(time.sleeps, 1);
    }

    #[test]
    fn a_trial_gives_up_once_its_patience_is_spent() {
        let (_dir, db) = db();
        fence(&db, &update("u1", "r1"));
        let _held = DbLock::try_acquire(&db).unwrap();
        let mut time = FakeTime::new();
        assert!(matches!(
            admit(
                &db,
                Role::Trial {
                    update_id: "u1",
                    run: "r1",
                },
                &mut time
            ),
            Err(CustodyError::Locked(_))
        ));
        assert!(time.elapsed >= TRIAL_LOCK_PATIENCE, "{:?}", time.elapsed);
    }

    #[test]
    fn the_updater_waits_for_the_lock_and_checks_no_fence() {
        let (_dir, db) = db();
        fence(&db, &update("u1", "r1"));
        let patience = Duration::from_secs(1);
        let held = DbLock::try_acquire(&db).unwrap();
        let mut time = FakeTime::new();
        assert!(matches!(
            admit(&db, Role::Updater { patience }, &mut time),
            Err(CustodyError::Locked(_))
        ));
        assert!(time.elapsed >= patience);
        drop(held);
        admit(&db, Role::Updater { patience }, &mut FakeTime::new()).unwrap();
    }
}
