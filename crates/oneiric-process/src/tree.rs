//! A long-lived child talking over pipes, contained with everything it starts.

use std::io;
use std::process::{ChildStderr, ChildStdin, ChildStdout, Stdio};
use std::time::{Duration, Instant};

use process_wrap::std::{ChildWrapper, CommandWrap};

/// How a [`ProcessTree::stop`] ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stopped {
    /// Every process of the tree exited within the grace period.
    Exited,
    /// Something was still running when the grace period ended, and the
    /// whole tree was killed.
    Killed,
}

/// A process started by [`crate::Spawn::start_tree`], with every process it
/// starts in turn.
///
/// On Windows the process is created suspended, assigned to a job object of
/// its own with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, and only then resumed,
/// so it cannot start anything outside the job. Killing the tree terminates
/// the job. This handle holds the only handle to the job, so the tree also
/// dies when the handle is dropped or the process holding it exits, crash
/// included.
///
/// Elsewhere the process leads a new process group, which its descendants
/// join unless they leave it on purpose (`setsid`, `setpgid`), and killing
/// the tree sends `SIGKILL` to the group. The tree dies when the handle is
/// dropped, but not when the process holding it crashes: Unix has no
/// equivalent of kill-on-close.
pub struct ProcessTree {
    child: Box<dyn ChildWrapper>,
    /// Every process of the tree is known to have exited. Once set, the
    /// tree is never signalled again: on Unix an empty group's ID is free
    /// for reuse. (Between the last member exiting and this being set, a
    /// kill could in principle reach a new group that took the ID, the
    /// window every `killpg`-based supervisor has; it needs the PID space
    /// to wrap around in that moment.)
    gone: bool,
}

impl std::fmt::Debug for ProcessTree {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProcessTree")
            .field("pid", &self.pid())
            .field("gone", &self.gone)
            .finish()
    }
}

/// How often [`ProcessTree::stop`] looks at the tree during its grace period.
const POLL: Duration = Duration::from_millis(20);

pub(crate) fn start(mut command: std::process::Command) -> io::Result<ProcessTree> {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut command = CommandWrap::from(command);
    #[cfg(windows)]
    {
        use process_wrap::std::{CreationFlags, JobObject, KillOnDrop};
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        // JobObject adds CREATE_SUSPENDED, assigns the process to a new job
        // and resumes it; KillOnDrop (last, as process-wrap asks) is what
        // sets JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE on that job.
        command
            .wrap(CreationFlags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW))
            .wrap(JobObject)
            .wrap(KillOnDrop);
    }
    #[cfg(unix)]
    command.wrap(process_wrap::std::ProcessGroup::leader());
    Ok(ProcessTree {
        child: command.spawn()?,
        gone: false,
    })
}

impl ProcessTree {
    /// The PID of the process that was started, the root of the tree.
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Take the write end of the process's stdin. Dropping it closes stdin.
    pub fn take_stdin(&mut self) -> Option<ChildStdin> {
        self.child.stdin().take()
    }

    /// Take the read end of the process's stdout.
    pub fn take_stdout(&mut self) -> Option<ChildStdout> {
        self.child.stdout().take()
    }

    /// Take the read end of the process's stderr.
    pub fn take_stderr(&mut self) -> Option<ChildStderr> {
        self.child.stderr().take()
    }

    /// Whether every process of the tree has exited: the one started and
    /// everything it left behind. Never blocks.
    pub fn has_exited(&mut self) -> io::Result<bool> {
        if self.gone {
            return Ok(true);
        }
        // On Windows this also needs the job to be empty.
        if self.child.try_wait()?.is_none() {
            return Ok(false);
        }
        #[cfg(unix)]
        if group_has_members(self.pid())? {
            return Ok(false);
        }
        self.gone = true;
        Ok(true)
    }

    /// Stop the tree gracefully: close stdin (if it was not taken), give
    /// the tree `grace` to exit on its own, then kill whatever still runs.
    pub fn stop(mut self, grace: Duration) -> io::Result<Stopped> {
        drop(self.take_stdin());
        let deadline = Instant::now() + grace;
        loop {
            if self.has_exited()? {
                return Ok(Stopped::Exited);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            std::thread::sleep(left.min(POLL));
        }
        self.kill_tree()?;
        Ok(Stopped::Killed)
    }

    /// Kill every process of the tree now, and reap the one started.
    pub fn kill(mut self) -> io::Result<()> {
        self.kill_tree()
    }

    fn kill_tree(&mut self) -> io::Result<()> {
        if self.gone {
            return Ok(());
        }
        match self.child.start_kill() {
            Ok(()) => {}
            // Unix: the group has no members left.
            Err(err) if crate::is_no_such_process(&err) => {}
            Err(err) => return Err(err),
        }
        self.child.wait()?;
        self.gone = true;
        Ok(())
    }
}

impl Drop for ProcessTree {
    fn drop(&mut self) {
        let _ = self.kill_tree();
    }
}

/// Whether the process group `pgid` still has a member: signal 0 reaches
/// every member without doing anything, and fails with `ESRCH` when there
/// is none.
#[cfg(unix)]
fn group_has_members(pgid: u32) -> io::Result<bool> {
    let pgid = i32::try_from(pgid).map_err(io::Error::other)?;
    match nix::sys::signal::killpg(nix::unistd::Pid::from_raw(pgid), None) {
        // EPERM: a member we may not signal (it changed its user), but a member.
        Ok(()) | Err(nix::errno::Errno::EPERM) => Ok(true),
        Err(nix::errno::Errno::ESRCH) => Ok(false),
        Err(err) => Err(err.into()),
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::path::PathBuf;

    use crate::{Output, Spawn, wait_for_exit};

    use super::*;

    fn this_binary() -> PathBuf {
        std::env::current_exe().unwrap()
    }

    /// This test binary, running only the helper test `name`.
    fn helper(name: &str) -> Spawn {
        Spawn::background(this_binary()).args([
            "--ignored",
            "--exact",
            &format!("tree::tests::{name}"),
            "--nocapture",
        ])
    }

    /// Start a grandchild that sleeps, and report its PID on stdout.
    fn start_a_grandchild() {
        let grandchild = helper("helper_sleeps").start().unwrap();
        println!("grandchild={}", grandchild.detach());
        io::stdout().flush().unwrap();
    }

    /// Helper process: the grandchild, which runs until it is killed.
    #[test]
    #[ignore = "helper process for the process tree tests"]
    fn helper_sleeps() {
        std::thread::sleep(Duration::from_secs(60));
    }

    /// Helper process: starts a grandchild, then exits once stdin closes,
    /// leaving the grandchild behind.
    #[test]
    #[ignore = "helper process for the process tree tests"]
    fn helper_leaves_a_grandchild() {
        start_a_grandchild();
        let _ = io::stdin().read_to_end(&mut Vec::new());
    }

    /// Helper process: starts a grandchild and ignores stdin closing.
    #[test]
    #[ignore = "helper process for the process tree tests"]
    fn helper_ignores_stdin() {
        start_a_grandchild();
        std::thread::sleep(Duration::from_secs(60));
    }

    /// Helper process: echoes each line of stdin to stdout and stderr, and
    /// exits once stdin closes.
    #[test]
    #[ignore = "helper process for the process tree tests"]
    fn helper_echoes() {
        for line in io::stdin().lines() {
            let line = line.unwrap();
            println!("out:{line}");
            eprintln!("err:{line}");
        }
    }

    /// Read lines until one starts with `prefix`, and return the rest of it.
    fn read_until(reader: &mut impl BufRead, prefix: &str) -> String {
        let mut line = String::new();
        loop {
            line.clear();
            assert!(
                reader.read_line(&mut line).unwrap() > 0,
                "no line starting {prefix}"
            );
            if let Some(rest) = line.trim_end().strip_prefix(prefix) {
                return rest.to_owned();
            }
        }
    }

    /// Start `name` as a tree and read its grandchild's PID.
    fn tree_with_a_grandchild(name: &str) -> (ProcessTree, u32) {
        let mut tree = helper(name).start_tree().unwrap();
        let mut stdout = BufReader::new(tree.take_stdout().unwrap());
        let grandchild = read_until(&mut stdout, "grandchild=").parse().unwrap();
        assert!(
            !wait_for_exit(grandchild, Duration::from_millis(100)).unwrap(),
            "the grandchild should still run"
        );
        (tree, grandchild)
    }

    fn assert_gone(pid: u32, what: &str) {
        assert!(
            wait_for_exit(pid, Duration::from_secs(10)).unwrap(),
            "the {what} is still running"
        );
    }

    #[test]
    fn a_tree_talks_over_its_pipes() {
        let mut tree = helper("helper_echoes").start_tree().unwrap();
        let mut stdin = tree.take_stdin().unwrap();
        let mut stdout = BufReader::new(tree.take_stdout().unwrap());
        let mut stderr = BufReader::new(tree.take_stderr().unwrap());
        writeln!(stdin, "hello").unwrap();
        stdin.flush().unwrap();
        assert_eq!(read_until(&mut stdout, "out:"), "hello");
        assert_eq!(read_until(&mut stderr, "err:"), "hello");
        drop(stdin);
        assert_eq!(tree.stop(Duration::from_secs(10)).unwrap(), Stopped::Exited);
    }

    #[test]
    fn stopping_kills_what_outlives_the_grace_period() {
        let (tree, grandchild) = tree_with_a_grandchild("helper_leaves_a_grandchild");
        let pid = tree.pid();
        assert_eq!(
            tree.stop(Duration::from_millis(500)).unwrap(),
            Stopped::Killed
        );
        assert_gone(pid, "child");
        assert_gone(grandchild, "grandchild");
    }

    #[test]
    fn stopping_kills_a_child_that_ignores_stdin() {
        let (tree, grandchild) = tree_with_a_grandchild("helper_ignores_stdin");
        let pid = tree.pid();
        assert_eq!(
            tree.stop(Duration::from_millis(300)).unwrap(),
            Stopped::Killed
        );
        assert_gone(pid, "child");
        assert_gone(grandchild, "grandchild");
    }

    #[test]
    fn killing_a_tree_kills_the_grandchild() {
        let (tree, grandchild) = tree_with_a_grandchild("helper_ignores_stdin");
        let pid = tree.pid();
        tree.kill().unwrap();
        assert_gone(pid, "child");
        assert_gone(grandchild, "grandchild");
    }

    #[test]
    fn dropping_a_tree_kills_the_grandchild() {
        let (tree, grandchild) = tree_with_a_grandchild("helper_ignores_stdin");
        let pid = tree.pid();
        drop(tree);
        assert_gone(pid, "child");
        assert_gone(grandchild, "grandchild");
    }

    #[test]
    fn a_tree_has_exited_only_when_every_process_has() {
        let (mut tree, grandchild) = tree_with_a_grandchild("helper_leaves_a_grandchild");
        drop(tree.take_stdin());
        assert_gone(tree.pid(), "child");
        assert!(!tree.has_exited().unwrap(), "the grandchild still runs");
        drop(tree);
        assert_gone(grandchild, "grandchild");
    }

    /// Helper process: starts a tree with a grandchild, reports both PIDs,
    /// and exits without stopping it, as a crashing daemon would.
    #[cfg(windows)]
    #[test]
    #[ignore = "helper process for a_tree_dies_with_its_starter"]
    fn helper_starts_a_tree_and_exits() {
        let (tree, grandchild) = tree_with_a_grandchild("helper_ignores_stdin");
        println!("tree: child={} grandchild={grandchild}", tree.pid());
        io::stdout().flush().unwrap();
        // Exit with the tree running: no destructor runs.
        std::process::exit(0);
    }

    /// On Windows the job object kills the tree when its last handle
    /// closes, which happens when the starter exits, however it exits.
    #[cfg(windows)]
    #[test]
    fn a_tree_dies_with_its_starter() {
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = done.send(helper("helper_starts_a_tree_and_exits").run());
        });
        let run = finished
            .recv_timeout(Duration::from_secs(30))
            .expect("the starter's output pipe stayed open")
            .unwrap();
        let stdout = String::from_utf8_lossy(&run.stdout).into_owned();
        let line = stdout
            .lines()
            .find_map(|line| line.strip_prefix("tree: "))
            .unwrap_or_else(|| panic!("no report in {stdout}"));
        let pid = |name: &str| -> u32 {
            line.split(' ')
                .find_map(|kv| kv.strip_prefix(&format!("{name}=")))
                .unwrap()
                .parse()
                .unwrap()
        };
        assert_gone(pid("child"), "child");
        assert_gone(pid("grandchild"), "grandchild");
    }

    #[test]
    fn a_tree_needs_an_absolute_program() {
        let err = Spawn::background("relative-program")
            .start_tree()
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn a_tree_refuses_a_batch_file() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("tool.cmd");
        std::fs::write(&script, "@echo off\r\n").unwrap();
        let err = Spawn::background(&script).start_tree().unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn only_a_background_spawn_starts_a_tree() {
        for spawn in [Spawn::gui(this_binary()), Spawn::daemon(this_binary())] {
            let err = spawn.start_tree().unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        }
        let err = Spawn::background(this_binary())
            .output(Output::AppendTo(std::env::temp_dir().join("x.log")))
            .start_tree()
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }
}
