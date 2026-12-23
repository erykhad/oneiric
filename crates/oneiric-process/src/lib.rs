//! Process control: the only crate that may build a `std::process::Command`
//! (clippy's `disallowed_methods` enforces it everywhere else).
//!
//! Rules this crate keeps:
//! - A process is killed only through the [`Child`] or [`ProcessTree`]
//!   returned when it was spawned here, and a tree only kills the processes
//!   it contains. Nothing is ever killed by name or by a PID learned
//!   elsewhere.
//! - A process this crate did not spawn can only be waited for
//!   ([`wait_for_exit`]) or, on Windows, watched for what it starts
//!   ([`Programs`]), never signalled.
//!
//! - A long-lived process started with [`Spawn::daemon`] inherits none of
//!   its starter's handles, so it cannot keep a caller's pipe open (a
//!   script running `out=$(oneiric-updater apply ...)` would otherwise hang
//!   until the daemon exits). It opens its own log file.
//!
//! - On Windows a daemon also breaks away from its starter's job object, so
//!   a job that kills its processes on close (a terminal's, an IDE task
//!   runner's, CI's) does not take it down. A job that does not allow
//!   breakaway keeps it; [`Child::stayed_in_callers_job`] says so. The
//!   daemon the updater starts must outlive the updater.
//!
//! - An agent process (a coding agent talking over stdin and stdout) is the
//!   opposite: it and everything it starts (shells, MCP servers, background
//!   jobs) must die with its handle. [`Spawn::start_tree`] starts it with
//!   piped stdio in a [`ProcessTree`]: on Windows a job object of its own
//!   that kills its processes when closed, which the process joins before
//!   it can run; elsewhere a process group of its own. The tree is stopped
//!   gracefully ([`ProcessTree::stop`]: close stdin, wait, kill) or at once,
//!   and dropping it kills it.
//!
//! - [`resolve_program`] finds a program on `PATH` without letting the
//!   current directory decide, and refuses `.cmd` and `.bat` files, which
//!   Windows runs through `cmd.exe` with its metacharacters live inside
//!   arguments (CVE-2024-27980). Arguments are never passed through a shell.
//!
//! - The one exception is [`Script`]: a command line the user wrote
//!   themselves (a worktree's setup script), which the platform's shell
//!   runs on purpose, in a [`ProcessTree`], with a time limit.

use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};

#[cfg(windows)]
mod programs;
mod resolve;
mod script;
mod tree;

#[cfg(windows)]
pub use programs::Programs;
pub use resolve::{ResolveError, resolve_program, resolve_program_in};
pub use script::{Script, ScriptEnd, ScriptRun};
pub use tree::{ProcessTree, Stopped};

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
    /// Passed after `args` exactly as written, unquoted (Windows only;
    /// for [`Script`]'s `cmd.exe`, which does not follow Rust's quoting).
    raw: Option<OsString>,
    output: Output,
    current_dir: Option<PathBuf>,
    /// Environment changes: a value to set, or `None` to remove.
    env: Vec<(OsString, Option<OsString>)>,
    /// What [`Spawn::run`] writes to the program's stdin; none: no stdin.
    input: Option<Vec<u8>>,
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
    /// handle inheritance off instead, and with `CREATE_BREAKAWAY_FROM_JOB`
    /// so the daemon leaves the caller's job object. If that job does not
    /// allow breakaway (`CreateProcessW` fails with access denied), the
    /// daemon is started again without it and stays in the job
    /// ([`Child::stayed_in_callers_job`]). Elsewhere the standard library
    /// already marks its own descriptors close-on-exec, and the three
    /// standard streams are pointed at the null device.
    pub fn daemon(program: impl Into<PathBuf>) -> Self {
        Self::new(program, Kind::Daemon)
    }

    fn new(program: impl Into<PathBuf>, kind: Kind) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            raw: None,
            output: Output::Null,
            current_dir: None,
            env: Vec::new(),
            input: None,
            kind,
        }
    }

    /// Give [`Spawn::run`]'s program `input` on its stdin, then close it.
    pub fn input(mut self, input: impl Into<Vec<u8>>) -> Self {
        self.input = Some(input.into());
        self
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

    /// Pass `raw` after the arguments as it is, with no quoting. Only
    /// [`Script`] needs it, for `cmd.exe`.
    #[cfg(windows)]
    pub(crate) fn raw_arg(mut self, raw: OsString) -> Self {
        self.raw = Some(raw);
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

    /// Set an environment variable for the process. Not for
    /// [`Spawn::daemon`], which inherits the caller's environment as it is.
    pub fn env(mut self, key: impl Into<OsString>, value: impl Into<OsString>) -> Self {
        self.env.push((key.into(), Some(value.into())));
        self
    }

    /// Remove an environment variable for the process. Not for
    /// [`Spawn::daemon`].
    pub fn env_remove(mut self, key: impl Into<OsString>) -> Self {
        self.env.push((key.into(), None));
        self
    }

    fn apply_env(&self, command: &mut std::process::Command) {
        for (key, value) in &self.env {
            match value {
                Some(value) => command.env(key, value),
                None => command.env_remove(key),
            };
        }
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
        self.apply_env(&mut command);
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
        if !self.env.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a daemon inherits the environment as it is; pass it options instead",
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

impl Spawn {
    /// Start a long-lived process that talks over pipes (an agent), with
    /// piped stdin, stdout and stderr, contained with every process it
    /// starts in turn in a [`ProcessTree`]: killing or dropping the tree
    /// kills all of them. Only for [`Spawn::background`] (no console window,
    /// its own process group); [`Output`] does not apply, the pipes replace
    /// it.
    ///
    /// The program must be an absolute path (from [`resolve_program`] or a
    /// known location), so what runs never depends on a platform's search
    /// order, and must not be a `.cmd` or `.bat` file
    /// ([`ResolveError::BatchFile`]). Arguments reach it without a shell.
    #[allow(clippy::disallowed_methods)] // this crate is the sanctioned place
    pub fn start_tree(self) -> io::Result<ProcessTree> {
        let invalid = |message: String| Err(io::Error::new(io::ErrorKind::InvalidInput, message));
        if self.kind != Kind::Background {
            return invalid("only a background process can be started as a tree".into());
        }
        if self.output != Output::Null {
            return invalid("a process tree talks over pipes, so it takes no output file".into());
        }
        if !self.program.is_absolute() {
            return invalid(format!(
                "{} is not an absolute path; resolve it first",
                self.program.display()
            ));
        }
        if resolve::is_batch_file(&self.program) {
            return Err(ResolveError::BatchFile(self.program).into());
        }
        let mut command = std::process::Command::new(&self.program);
        command.args(&self.args);
        #[cfg(windows)]
        if let Some(raw) = &self.raw {
            use std::os::windows::process::CommandExt;
            command.raw_arg(raw);
        }
        if let Some(dir) = &self.current_dir {
            command.current_dir(dir);
        }
        self.apply_env(&mut command);
        tree::start(command)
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
        command.args(&self.args).stdin(if self.input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
        if let Some(dir) = &self.current_dir {
            command.current_dir(dir);
        }
        self.apply_env(&mut command);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let output = match self.input {
            None => command.output()?,
            Some(input) => {
                command.stdout(Stdio::piped()).stderr(Stdio::piped());
                let mut child = command.spawn()?;
                // Written on its own thread, so a program that writes a lot
                // before reading all of it cannot block on a full pipe.
                let writer = child.stdin.take().map(|mut stdin| {
                    std::thread::spawn(move || {
                        use std::io::Write as _;
                        stdin.write_all(&input)
                    })
                });
                let output = child.wait_with_output()?;
                if let Some(writer) = writer {
                    writer
                        .join()
                        .map_err(|_| io::Error::other("writing stdin panicked"))??;
                }
                output
            }
        };
        Ok(Finished {
            code: output.status.code(),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }
}

/// How often [`Spawn::run_within`] looks whether the program is done.
const POLL: Duration = Duration::from_millis(20);

impl Spawn {
    /// [`Spawn::run`], for at most `limit`: past it the program and all it
    /// started are killed, and the error is [`io::ErrorKind::TimedOut`].
    /// What it left running when it ended is stopped too. As for
    /// [`Spawn::start_tree`] the program is an absolute path, and it gets
    /// no input.
    pub fn run_within(self, limit: Duration) -> io::Result<Finished> {
        let read = |pipe: Option<Box<dyn io::Read + Send>>| {
            std::thread::spawn(move || {
                let mut bytes = Vec::new();
                if let Some(mut pipe) = pipe {
                    let _ = pipe.read_to_end(&mut bytes);
                }
                bytes
            })
        };
        let mut tree = self.start_tree()?;
        drop(tree.take_stdin());
        let stdout = read(tree.take_stdout().map(|pipe| Box::new(pipe) as _));
        let stderr = read(tree.take_stderr().map(|pipe| Box::new(pipe) as _));
        let deadline = Instant::now() + limit;
        let status = loop {
            if let Some(status) = tree.try_wait()? {
                break Some(status);
            }
            if Instant::now() >= deadline {
                break None;
            }
            std::thread::sleep(POLL);
        };
        // Closes the pipes the readers wait on, too.
        tree.kill()?;
        let Some(status) = status else {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("it took longer than {} s", limit.as_secs()),
            ));
        };
        let whole = |reader: std::thread::JoinHandle<Vec<u8>>| {
            let failed = |_| io::Error::other("reading what it printed panicked");
            reader.join().map_err(failed)
        };
        Ok(Finished {
            code: status.code(),
            stdout: whole(stdout)?,
            stderr: whole(stderr)?,
        })
    }
}

/// A process spawned by this crate. Dropping it leaves the process running;
/// call [`Child::kill`] to stop it. For a process whose descendants must
/// die with it, use [`Spawn::start_tree`].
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

    /// Whether this daemon stayed in its starter's job object: `true` only
    /// for a [`Spawn::daemon`] on Windows whose starter runs in a job that
    /// does not allow breakaway. It then ends when that job does, if the
    /// job kills its processes on close.
    pub fn stayed_in_callers_job(&self) -> bool {
        match &self.inner {
            Inner::Std(_) => false,
            #[cfg(windows)]
            Inner::Win(process) => process.stayed_in_callers_job(),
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
        stayed_in_callers_job: bool,
    }

    impl std::fmt::Debug for Process {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("Process").field("pid", &self.pid()).finish()
        }
    }

    pub(crate) fn os_error(err: co::ERROR) -> io::Error {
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
        let create = |flags: co::CREATE| {
            let mut startup = w::STARTUPINFO::default();
            w::CreateProcess(
                None,
                Some(&command_line),
                None,
                None,
                false, // inherit no handles
                flags,
                &[],
                dir,
                &mut startup,
            )
        };
        let flags = co::CREATE::NEW_PROCESS_GROUP | co::CREATE::NO_WINDOW;
        // Out of the caller's job object, so a job that kills its processes
        // when it closes (a terminal's, an IDE task runner's, CI's) does not
        // take the daemon with it. Outside a job the flag does nothing.
        match create(flags | co::CREATE::BREAKAWAY_FROM_JOB) {
            Ok(info) => Ok(Process {
                info,
                stayed_in_callers_job: false,
            }),
            // The caller's job does not allow breakaway: start the daemon
            // inside it rather than not at all, and say so.
            Err(co::ERROR::ACCESS_DENIED) => Ok(Process {
                info: create(flags).map_err(os_error)?,
                stayed_in_callers_job: true,
            }),
            Err(err) => Err(os_error(err)),
        }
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

        pub(crate) fn stayed_in_callers_job(&self) -> bool {
            self.stayed_in_callers_job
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
    fn a_run_with_a_limit_captures_output_and_exit_code() {
        let git = || Spawn::background(resolve_program("git").unwrap());
        let limit = Duration::from_secs(30);
        let finished = git().arg("--version").run_within(limit).unwrap();
        assert!(finished.success());
        assert!(finished.stdout.starts_with(b"git version "));
        let refused = git().arg("no-such-command").run_within(limit).unwrap();
        assert_eq!(refused.code, Some(1));
        assert!(!refused.stderr.is_empty());
    }

    #[test]
    fn a_run_past_its_limit_is_killed() {
        let program = if cfg!(windows) { "ping" } else { "sleep" };
        let mut sleeper = sleeper(30);
        sleeper.program = resolve_program(program).unwrap();
        let started = Instant::now();
        let err = sleeper.run_within(Duration::from_millis(200)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn run_gives_its_input_on_stdin() {
        // git, which the daemon needs anyway, hashes its stdin.
        let finished = Spawn::background(resolve_program("git").unwrap())
            .args(["hash-object", "--stdin"])
            .input("hello\n")
            .run()
            .unwrap();
        assert!(finished.success(), "{finished:?}");
        assert_eq!(
            String::from_utf8_lossy(&finished.stdout).trim(),
            "ce013625030ba8dba906f756967f9e9ca394464a"
        );
    }

    fn print_env(key: &str) -> Spawn {
        if cfg!(windows) {
            // `set` prints every variable starting with the name, or fails.
            Spawn::background("cmd").args(["/C", "set", key])
        } else {
            Spawn::background("sh").args(["-c", &format!("echo ${{{key}-unset}}")])
        }
    }

    #[test]
    fn the_environment_can_be_set_and_removed() {
        let key = "ONEIRIC_PROCESS_TEST_VAR";
        let set = print_env(key).env(key, "on").run().unwrap();
        assert!(
            String::from_utf8_lossy(&set.stdout).contains("on"),
            "{set:?}"
        );
        let removed = print_env(key).env(key, "on").env_remove(key).run().unwrap();
        assert!(
            !String::from_utf8_lossy(&removed.stdout).contains("on"),
            "{removed:?}"
        );
    }

    #[test]
    fn a_daemon_takes_no_environment_changes() {
        let started = sleeper(1).env("A", "B").start();
        assert!(started.is_ok(), "a background process takes them");
        started.unwrap().kill().unwrap();
        let program = if cfg!(windows) { "ping" } else { "sleep" };
        let err = Spawn::daemon(program).env_remove("A").start().unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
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

    /// Helper process: sleeps a few seconds, a daemon that ends on its own.
    #[test]
    #[ignore = "helper process for the job object tests"]
    fn helper_sleeps_briefly() {
        std::thread::sleep(Duration::from_secs(5));
    }

    /// What a job helper found, from its `job-test:` line.
    #[cfg(windows)]
    #[derive(Debug)]
    struct JobReport {
        pid: u32,
        in_job: bool,
        stayed: bool,
    }

    /// Helper process: put this process in a new job that kills its
    /// processes when it closes (allowing breakaway if `breakaway_ok`),
    /// start `daemon` (a helper test of this binary) the way the updater
    /// starts `oneiricd`, report on stdout, and exit, which closes the job.
    #[cfg(windows)]
    fn start_a_daemon_in_a_job(breakaway_ok: bool, daemon: &str) {
        let mut limits = win32job::ExtendedLimitInfo::new();
        limits.limit_kill_on_job_close();
        if breakaway_ok {
            limits.limit_breakaway_ok();
        }
        let job = win32job::Job::create_with_limit_info(&limits).unwrap();
        job.assign_current_process().unwrap();
        let exe = std::env::current_exe().unwrap();
        let child = Spawn::daemon(&exe)
            .args(["--ignored", "--exact", daemon])
            .start()
            .unwrap();
        let in_job = job
            .query_process_id_list()
            .unwrap()
            .contains(&(child.pid() as usize));
        println!(
            "job-test: pid={} in_job={in_job} stayed={}",
            child.pid(),
            child.stayed_in_callers_job()
        );
        child.detach();
        // Closed when this process exits (after the report), not before:
        // closing it kills this process too.
        let _ = job.into_handle();
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "helper process for a_daemon_breaks_away_from_the_callers_job"]
    fn helper_in_a_job_that_allows_breakaway() {
        start_a_daemon_in_a_job(true, "tests::helper_sleeps_briefly");
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "helper process for a_daemon_stays_in_a_job_that_forbids_breakaway"]
    fn helper_in_a_job_that_forbids_breakaway() {
        start_a_daemon_in_a_job(false, "tests::helper_sleeps");
    }

    /// Run a job helper and read its report.
    #[cfg(windows)]
    fn job_helper(name: &str) -> JobReport {
        let exe = std::env::current_exe().unwrap();
        let run = Spawn::background(&exe)
            .args(["--ignored", "--exact", name, "--nocapture"])
            .run()
            .unwrap();
        let stdout = String::from_utf8_lossy(&run.stdout).into_owned();
        assert!(
            run.success(),
            "{stdout}{}",
            String::from_utf8_lossy(&run.stderr)
        );
        let line = stdout
            .lines()
            .find_map(|line| line.strip_prefix("job-test: "))
            .unwrap_or_else(|| panic!("no report in {stdout}"));
        let field = |name: &str| {
            line.split(' ')
                .find_map(|kv| kv.strip_prefix(&format!("{name}=")))
                .unwrap_or_else(|| panic!("no {name} in {line}"))
                .to_owned()
        };
        JobReport {
            pid: field("pid").parse().unwrap(),
            in_job: field("in_job").parse().unwrap(),
            stayed: field("stayed").parse().unwrap(),
        }
    }

    /// Known gap 3: a daemon the updater started stayed in the updater's
    /// job object, so a caller's kill-on-close job (a terminal, an IDE task
    /// runner, CI) took the committed daemon down with it.
    #[cfg(windows)]
    #[test]
    fn a_daemon_breaks_away_from_the_callers_job() {
        let report = job_helper("tests::helper_in_a_job_that_allows_breakaway");
        assert!(!report.in_job, "{report:?}");
        assert!(!report.stayed, "{report:?}");
        // The helper has exited and its job has closed, killing what was in
        // it; the daemon lives on, and ends on its own.
        assert!(
            !wait_for_exit(report.pid, Duration::from_secs(1)).unwrap(),
            "the daemon died with the caller's job"
        );
        assert!(wait_for_exit(report.pid, Duration::from_secs(20)).unwrap());
    }

    /// A job that forbids breakaway makes `CreateProcessW` fail with access
    /// denied; the daemon is still started, inside the caller's job, and
    /// says so.
    #[cfg(windows)]
    #[test]
    fn a_daemon_stays_in_a_job_that_forbids_breakaway() {
        let report = job_helper("tests::helper_in_a_job_that_forbids_breakaway");
        assert!(report.in_job, "{report:?}");
        assert!(report.stayed, "{report:?}");
        // It died with the helper's kill-on-close job, long before its own
        // 30 s were up.
        assert!(wait_for_exit(report.pid, Duration::from_secs(10)).unwrap());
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
