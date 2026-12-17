//! The boundary between the updater and the machine: [`Host`] starts,
//! watches and stops processes, tells time and measures free space, so
//! every path of `apply` and `recover` is tested without real processes.
//! [`SystemHost`] is the real one.

use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use oneiric_install::custody::{RealTime, Wait};
use oneiric_install::launch::DaemonLaunch;

/// How the updater starts, watches and stops processes, tells time (its
/// [`Wait`] clock, which waits for the database lock too) and measures
/// free space.
pub trait Host: Wait {
    type Child;
    /// Wait for a process this updater did not start. `true` if it exited.
    fn wait_for_exit(&mut self, pid: u32, timeout: Duration) -> io::Result<bool>;
    /// Start `oneiricd` as `launch` says (which names its log file). It
    /// must inherit nothing from the updater.
    fn spawn_daemon(&mut self, program: &Path, launch: &DaemonLaunch) -> io::Result<Self::Child>;
    fn pid(&self, child: &Self::Child) -> u32;
    fn has_exited(&mut self, child: &mut Self::Child) -> io::Result<bool>;
    /// Kill a child this updater started, and wait until it is gone.
    fn kill(&mut self, child: Self::Child) -> io::Result<()>;
    /// Leave a child running after the updater exits.
    fn detach(&mut self, child: Self::Child);
    /// Bytes free for this user on the volume holding `dir`, and which
    /// volume that is; `None` where the platform cannot tell.
    fn available_space(&self, dir: &Path) -> io::Result<Option<FreeSpace>>;
    /// Bytes the database at `db` occupies (main file and WAL), as
    /// [`oneiric_store::footprint`] measures them.
    fn state_footprint(&self, db: &Path) -> u64;
}

/// Free space on one volume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FreeSpace {
    pub bytes: u64,
    /// The volume's root (e.g. `C:\`); two directories with the same one
    /// share their free space.
    pub volume: PathBuf,
}

/// Real processes through `oneiric-process`, the real clock and disk.
#[derive(Debug, Default)]
pub struct SystemHost;

impl Host for SystemHost {
    type Child = oneiric_process::Child;

    fn wait_for_exit(&mut self, pid: u32, timeout: Duration) -> io::Result<bool> {
        oneiric_process::wait_for_exit(pid, timeout)
    }

    fn spawn_daemon(&mut self, program: &Path, launch: &DaemonLaunch) -> io::Result<Self::Child> {
        let dir = program.parent().unwrap_or(program);
        let child = oneiric_process::Spawn::daemon(program)
            .args(launch.to_args())
            .current_dir(dir)
            .start()?;
        if child.stayed_in_callers_job() {
            eprintln!(
                "oneiric-updater: warning: {} (pid {}) runs inside this updater's job object, \
                 which does not allow breakaway; it stops if that job is closed with \
                 kill-on-close",
                program.display(),
                child.pid()
            );
        }
        Ok(child)
    }

    fn pid(&self, child: &Self::Child) -> u32 {
        child.pid()
    }

    fn has_exited(&mut self, child: &mut Self::Child) -> io::Result<bool> {
        child.has_exited()
    }

    fn kill(&mut self, child: Self::Child) -> io::Result<()> {
        child.kill()
    }

    fn detach(&mut self, child: Self::Child) {
        child.detach();
    }

    fn available_space(&self, dir: &Path) -> io::Result<Option<FreeSpace>> {
        crate::disk::available_space(dir)
    }

    fn state_footprint(&self, db: &Path) -> u64 {
        oneiric_store::footprint(db)
    }
}

impl Wait for SystemHost {
    fn now(&self) -> Instant {
        RealTime.now()
    }

    fn sleep(&mut self, duration: Duration) {
        RealTime.sleep(duration);
    }
}
