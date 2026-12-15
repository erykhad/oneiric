//! Process control: the only crate that may build a `std::process::Command`
//! (clippy's `disallowed_methods` enforces it everywhere else).
//!
//! Rules this crate keeps:
//! - A process is killed only through the [`Child`] returned when it was
//!   spawned here. Nothing is ever killed by name or by a PID learned elsewhere.
//! - A process this crate did not spawn can only be waited for
//!   ([`wait_for_exit`]), never signalled.
//!
//! - A long-lived process started with [`Spawn::daemon`] inherits none of
//!   its starter's handles, so it cannot keep a caller's pipe open (a
//!   script running `out=$(oneiric-updater apply ...)` would otherwise hang
//!   until the daemon exits). It opens its own log file.
//!
//! Job Objects with kill-on-close are not used yet on purpose: the daemon the
//! updater starts must outlive the updater. They arrive with `oneiric-pty`,
//! whose agent processes must die with the daemon.

use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

/// Where a background process's stdout and stderr go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Output {
    /// Discard it.
    Null,
    /// Append both streams to this file, creating it if needed.
    AppendTo(PathBuf),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Background,
    Gui,
    Daemon,
}

/// A process to start. Build it with [`Spawn::background`] or [`Spawn::gui`].
#[derive(Debug, Clone)]
#[must_use = "a Spawn does nothing until `start` is called"]
pub struct Spawn {
    program: PathBuf,
    args: Vec<OsString>,
    output: Output,
    current_dir: Option<PathBuf>,
    kind: Kind,
}

impl Spawn {
    /// A process with no console window and its own process group, so a
    /// Ctrl+C aimed at the parent's console does not reach it. Use it for
    /// `oneiricd` and other headless helpers.
    pub fn background(program: impl Into<PathBuf>) -> Self {
        Self::new(program, Kind::Background)
    }

    /// A GUI program, started and left to run on its own (the launcher uses it
    /// to start the desktop app).
    pub fn gui(program: impl Into<PathBuf>) -> Self {
        Self::new(program, Kind::Gui)
    }

    /// A long-lived background process (`oneiricd`) that must not hold on to
    /// anything of ours: like [`Spawn::background`], but it inherits no
    /// handles at all, not even stdin, stdout and stderr. [`Output`] does
    /// not apply (setting it makes `start` fail); the program writes its own
    /// log file.
    ///
    /// On Windows `std::process::Command` always lets the child inherit
    /// every inheritable handle of the parent, including a pipe the parent
    /// itself inherited as its stdout. This uses `CreateProcessW` with
    /// handle inheritance off instead. Elsewhere the standard library
    /// already marks its own descriptors close-on-exec, and the three
    /// standard streams are pointed at the null device.
    pub fn daemon(program: impl Into<PathBuf>) -> Self {
        Self::new(program, Kind::Daemon)
    }

    fn new(program: impl Into<PathBuf>, kind: Kind) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            output: Output::Null,
            current_dir: None,
            kind,
        }
    }

    pub fn arg(mut self, arg: impl Into<OsString>) -> Self {
        self.args.push(arg.into());
        self
    }

    pub fn args<I, A>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = A>,
        A: Into<OsString>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    pub fn output(mut self, output: Output) -> Self {
        self.output = output;
        self
    }

    pub fn current_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.current_dir = Some(dir.into());
        self
    }

    /// Start the process.
    #[allow(clippy::disallowed_methods)] // this crate is the sanctioned place
    pub fn start(self) -> io::Result<Child> {
        if self.kind == Kind::Daemon {
            return self.start_daemon();
        }
        let mut command = std::process::Command::new(&self.program);
        command.args(&self.args).stdin(Stdio::null());
        if let Some(dir) = &self.current_dir {
            command.current_dir(dir);
        }
        match &self.output {
            Output::Null => {
                command.stdout(Stdio::null()).stderr(Stdio::null());
            }
            Output::AppendTo(path) => {
                let file = OpenOptions::new().create(true).append(true).open(path)?;
                command.stdout(file.try_clone()?).stderr(file);
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            let flags = match self.kind {
                Kind::Background | Kind::Daemon => CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW,
                Kind::Gui => CREATE_NEW_PROCESS_GROUP,
            };
            command.creation_flags(flags);
        }
        #[cfg(not(windows))]
        let _ = self.kind;
        Ok(Child {
            inner: Inner::Std(command.spawn()?),
        })
    }

    fn start_daemon(self) -> io::Result<Child> {
        if self.output != Output::Null {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a daemon inherits no handles, so it cannot be given an output file; pass it a log path instead",
            ));
        }
        #[cfg(windows)]
        {
            let process =
                windows::spawn_isolated(&self.program, &self.args, self.current_dir.as_deref())?;
            Ok(Child {
                inner: Inner::Win(process),
            })
        }
        #[cfg(not(windows))]
        {
            use std::os::unix::process::CommandExt;
            #[allow(clippy::disallowed_methods)] // this crate is the sanctioned place
            let mut command = std::process::Command::new(&self.program);
            command
                .args(&self.args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .process_group(0);
            if let Some(dir) = &self.current_dir {
                command.current_dir(dir);
            }
            Ok(Child {
                inner: Inner::Std(command.spawn()?),
            })
        }
    }
}

/// A process that ran to completion, with its captured output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finished {
    /// The exit code, or `None` if it was ended by a signal.
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl Finished {
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }
}

impl Spawn {
    /// Run the process to completion and capture stdout and stderr (the
    /// configured [`Output`] is ignored). For short-lived tools.
    #[allow(clippy::disallowed_methods)] // this crate is the sanctioned place
    pub fn run(self) -> io::Result<Finished> {
        let mut command = std::process::Command::new(&self.program);
        command.args(&self.args).stdin(Stdio::null());
        if let Some(dir) = &self.current_dir {
            command.current_dir(dir);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let output = command.output()?;
        Ok(Finished {
            code: output.status.code(),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }
}

/// A process spawned by this crate. Dropping it leaves the process running;
/// call [`Child::kill`] to stop it.
#[derive(Debug)]
pub struct Child {
    inner: Inner,
}

#[derive(Debug)]
enum Inner {
    Std(std::process::Child),
    #[cfg(windows)]
    Win(windows::Process),
}

impl Child {
    pub fn pid(&self) -> u32 {
        match &self.inner {
            Inner::Std(child) => child.id(),
            #[cfg(windows)]
            Inner::Win(process) => process.pid(),
        }
    }

    /// Whether the process has exited. Never blocks.
    pub fn has_exited(&mut self) -> io::Result<bool> {
        match &mut self.inner {
            Inner::Std(child) => Ok(child.try_wait()?.is_some()),
            #[cfg(windows)]
            Inner::Win(process) => process.has_exited(),
        }
    }

    /// Kill the process (only this one, not its children) and reap it.
    pub fn kill(self) -> io::Result<()> {
        match self.inner {
            Inner::Std(mut child) => {
                if child.try_wait()?.is_some() {
                    return Ok(());
                }
                child.kill()?;
                child.wait()?;
                Ok(())
            }
            #[cfg(windows)]
            Inner::Win(process) => process.kill(),
        }
    }

    /// Stop tracking the process and leave it running.
    pub fn detach(self) -> u32 {
        self.pid()
    }
}

/// Wait up to `timeout` for the process `pid` to exit. Returns `true` if it
/// exited (or no such process exists) and `false` on timeout.
///
/// For processes this crate did not spawn, such as the daemon that asked the
/// updater to replace it. The PID must come from that process itself; never
/// look one up by name.
pub fn wait_for_exit(pid: u32, timeout: Duration) -> io::Result<bool> {
    let Ok(raw) = i32::try_from(pid) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("pid {pid} out of range"),
        ));
    };
    let mut handle = match waitpid_any::WaitHandle::open(raw) {
        Ok(handle) => handle,
        Err(err) if is_no_such_process(&err) => return Ok(true),
        Err(err) => return Err(err),
    };
    Ok(handle.wait_timeout(timeout)?.is_some())
}

fn is_no_such_process(err: &io::Error) -> bool {
    // Windows: OpenProcess fails with ERROR_INVALID_PARAMETER (87) for an
    // unknown PID. Unix: ESRCH (3).
    #[cfg(windows)]
    const NO_SUCH_PROCESS: i32 = 87;
    #[cfg(not(windows))]
    const NO_SUCH_PROCESS: i32 = 3;
    err.raw_os_error() == Some(NO_SUCH_PROCESS)
}

/// Starting a process on Windows with handle inheritance turned off.
#[cfg(windows)]
mod windows {
    use std::ffi::OsString;
    use std::io;
    use std::path::Path;

    use winsafe::{self as w, co};

    pub(crate) struct Process {
        info: w::guard::CloseHandlePiGuard,
    }

    impl std::fmt::Debug for Process {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("Process").field("pid", &self.pid()).finish()
        }
    }

    fn os_error(err: co::ERROR) -> io::Error {
        io::Error::from_raw_os_error(err.raw() as i32)
    }

    fn text<'a>(value: &'a std::ffi::OsStr, what: &str) -> io::Result<&'a str> {
        value.to_str().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{what} {value:?} is not valid Unicode"),
            )
        })
    }

    pub(crate) fn spawn_isolated(
        program: &Path,
        args: &[OsString],
        current_dir: Option<&Path>,
    ) -> io::Result<Process> {
        let program = text(program.as_os_str(), "program")?;
        if program.contains('"') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a program path cannot contain a double quote",
            ));
        }
        let mut command_line = format!("\"{program}\"");
        for arg in args {
            command_line.push(' ');
            append_arg(&mut command_line, text(arg, "argument")?);
        }
        let dir = current_dir
            .map(|dir| text(dir.as_os_str(), "directory"))
            .transpose()?;
        let mut startup = w::STARTUPINFO::default();
        let info = w::CreateProcess(
            None,
            Some(&command_line),
            None,
            None,
            false, // inherit no handles
            co::CREATE::NEW_PROCESS_GROUP | co::CREATE::NO_WINDOW,
            &[],
            dir,
            &mut startup,
        )
        .map_err(os_error)?;
        Ok(Process { info })
    }

    /// Quote one argument the way `CommandLineToArgvW` and the C runtime
    /// read it back (the same rules as the standard library).
    pub(crate) fn append_arg(line: &mut String, arg: &str) {
        let quote = arg.is_empty() || arg.contains([' ', '\t']);
        if quote {
            line.push('"');
        }
        let mut backslashes = 0usize;
        for c in arg.chars() {
            if c == '\\' {
                backslashes += 1;
            } else {
                if c == '"' {
                    line.extend(std::iter::repeat_n('\\', backslashes + 1));
                }
                backslashes = 0;
            }
            line.push(c);
        }
        if quote {
            line.extend(std::iter::repeat_n('\\', backslashes));
            line.push('"');
        }
    }

    impl Process {
        pub(crate) fn pid(&self) -> u32 {
            self.info.dwProcessId
        }

        pub(crate) fn has_exited(&self) -> io::Result<bool> {
            let state = self
                .info
                .hProcess
                .WaitForSingleObject(Some(0))
                .map_err(os_error)?;
            Ok(state == co::WAIT::OBJECT_0)
        }

        pub(crate) fn kill(self) -> io::Result<()> {
            if self.has_exited()? {
                return Ok(());
            }
            self.info.hProcess.TerminateProcess(1).map_err(os_error)?;
            self.info
                .hProcess
                .WaitForSingleObject(None)
                .map_err(os_error)?;
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    /// A command that runs for about `secs` seconds and prints nothing.
    fn sleeper(secs: u32) -> Spawn {
        if cfg!(windows) {
            Spawn::background("ping").args(["-n", &(secs + 1).to_string(), "127.0.0.1"])
        } else {
            Spawn::background("sleep").arg(secs.to_string())
        }
    }

    fn echo(text: &str) -> Spawn {
        if cfg!(windows) {
            Spawn::background("cmd").args(["/C", "echo", text])
        } else {
            Spawn::background("sh").args(["-c", &format!("echo {text}")])
        }
    }

    fn wait_until_exited(child: &mut Child) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !child.has_exited().unwrap() {
            assert!(Instant::now() < deadline, "child did not exit");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn a_spawned_child_can_be_killed() {
        let mut child = sleeper(30).start().unwrap();
        assert!(!child.has_exited().unwrap());
        let pid = child.pid();
        child.kill().unwrap();
        assert!(wait_for_exit(pid, Duration::from_secs(5)).unwrap());
    }

    #[test]
    fn waiting_for_a_running_process_times_out() {
        let child = sleeper(30).start().unwrap();
        let started = Instant::now();
        assert!(!wait_for_exit(child.pid(), Duration::from_millis(200)).unwrap());
        assert!(started.elapsed() >= Duration::from_millis(150));
        child.kill().unwrap();
    }

    #[test]
    fn waiting_returns_once_the_process_exits() {
        let child = sleeper(1).start().unwrap();
        let pid = child.detach();
        assert!(wait_for_exit(pid, Duration::from_secs(10)).unwrap());
    }

    #[test]
    fn a_detached_process_keeps_running() {
        let child = sleeper(2).start().unwrap();
        let pid = child.detach();
        assert!(!wait_for_exit(pid, Duration::from_millis(300)).unwrap());
        assert!(wait_for_exit(pid, Duration::from_secs(10)).unwrap());
    }

    #[test]
    fn output_is_appended_to_the_log_file() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "oneiric-process-log-{}-{nanos}.txt",
            std::process::id()
        ));
        std::fs::write(&path, "before\n").unwrap();
        let mut child = echo("hello")
            .output(Output::AppendTo(path.clone()))
            .start()
            .unwrap();
        wait_until_exited(&mut child);
        let log = std::fs::read_to_string(&path).unwrap();
        assert!(log.starts_with("before\n"), "{log}");
        assert!(log.contains("hello"), "{log}");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn run_captures_output_and_exit_code() {
        let finished = if cfg!(windows) {
            Spawn::background("cmd").args(["/C", "echo out & echo err 1>&2 & exit 3"])
        } else {
            Spawn::background("sh").args(["-c", "echo out; echo err >&2; exit 3"])
        }
        .run()
        .unwrap();
        assert_eq!(finished.code, Some(3));
        assert!(!finished.success());
        assert!(String::from_utf8_lossy(&finished.stdout).contains("out"));
        assert!(String::from_utf8_lossy(&finished.stderr).contains("err"));
    }

    #[test]
    fn spawning_a_missing_program_fails() {
        assert!(
            Spawn::background("definitely-not-a-real-program-oneiric")
                .start()
                .is_err()
        );
    }

    /// Helper process: runs only when a test starts this binary with
    /// `--ignored --exact tests::helper_sleeps`.
    #[test]
    #[ignore = "helper process for a_daemon_does_not_hold_the_callers_pipes"]
    fn helper_sleeps() {
        std::thread::sleep(Duration::from_secs(30));
    }

    /// Helper process: starts a long-lived child the way the updater starts
    /// a daemon, then exits at once.
    #[test]
    #[ignore = "helper process for a_daemon_does_not_hold_the_callers_pipes"]
    fn helper_starts_a_daemon_and_exits() {
        let exe = std::env::current_exe().unwrap();
        let child = Spawn::daemon(&exe)
            .args(["--ignored", "--exact", "tests::helper_sleeps"])
            .start()
            .unwrap();
        child.detach();
    }

    /// A caller that captures our output through a pipe (`out=$(updater)`)
    /// sees end of file when we exit, even though the daemon we started
    /// keeps running: the daemon holds none of our handles.
    #[test]
    fn a_daemon_does_not_hold_the_callers_pipes() {
        let exe = std::env::current_exe().unwrap();
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let run = Spawn::background(&exe)
                .args([
                    "--ignored",
                    "--exact",
                    "tests::helper_starts_a_daemon_and_exits",
                ])
                .run();
            let _ = done.send(run);
        });
        let run = finished
            .recv_timeout(Duration::from_secs(20))
            .expect("the daemon kept the caller's stdout pipe open");
        let run = run.unwrap();
        assert!(run.success(), "{}", String::from_utf8_lossy(&run.stdout));
    }

    #[test]
    fn a_daemon_can_be_watched_and_killed() {
        let exe = std::env::current_exe().unwrap();
        let mut child = Spawn::daemon(&exe)
            .args(["--ignored", "--exact", "tests::helper_sleeps"])
            .start()
            .unwrap();
        assert!(!child.has_exited().unwrap());
        let pid = child.pid();
        child.kill().unwrap();
        assert!(wait_for_exit(pid, Duration::from_secs(5)).unwrap());
    }

    #[test]
    fn a_daemon_cannot_be_given_an_output_file() {
        let err = Spawn::daemon("anything")
            .output(Output::AppendTo(std::env::temp_dir().join("x.log")))
            .start()
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[cfg(windows)]
    #[test]
    fn daemon_arguments_are_quoted_for_windows() {
        let quoted = |arg: &str| {
            let mut line = String::new();
            super::windows::append_arg(&mut line, arg);
            line
        };
        assert_eq!(quoted("plain"), "plain");
        assert_eq!(quoted(""), "\"\"");
        assert_eq!(quoted("C:\\Program Files\\x"), "\"C:\\Program Files\\x\"");
        assert_eq!(quoted("C:\\dir with space\\"), "\"C:\\dir with space\\\\\"");
        assert_eq!(quoted("say \"hi\""), "\"say \\\"hi\\\"\"");
        assert_eq!(quoted("a\\\"b"), "a\\\\\\\"b");
    }
}
