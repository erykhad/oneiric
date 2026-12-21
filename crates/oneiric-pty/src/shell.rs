//! Which shell a terminal runs, how it is started, and how it is made to
//! mark its commands.
//!
//! A shell that is known is started with a small script that runs after
//! the user's own profile and writes the marks [`crate::Screen`] reads
//! around the prompt: PowerShell (its text on the command line, so no
//! execution policy is in the way), bash (as its init file, which then
//! reads the profile bash would have) and cmd (its `PROMPT`, which cannot
//! say how a command went). Any other shell runs as it is: its terminal
//! works, without its commands told apart.

use std::io;
use std::path::{Path, PathBuf};

/// The script PowerShell runs after the user's profile.
const POWERSHELL: &str = include_str!("shell/powershell.ps1");
/// The script bash starts with.
const BASH: &str = include_str!("shell/bash.sh");
const BASH_FILE: &str = "bash.sh";
/// cmd's prompt, its own (`$P$G`) between the marks.
const CMD_PROMPT: &str = "$e]133;D$e\\$e]133;A$e\\$e]9;9;$P$e\\$P$G$e]133;B$e\\";
/// Tells [`BASH`] to read the profile a login shell does.
const BASH_LOGIN: &str = "ONEIRIC_SHELL_LOGIN";

/// A shell, by what its program is called.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellKind {
    PowerShell,
    Bash,
    Cmd,
    Other,
}

/// How a shell is started: its arguments, and the variables it needs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Start {
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    /// It marks its prompts.
    pub marks: bool,
}

impl ShellKind {
    pub fn of(program: &Path) -> Self {
        match stem(program).as_str() {
            "powershell" | "pwsh" => Self::PowerShell,
            "bash" => Self::Bash,
            "cmd" => Self::Cmd,
            _ => Self::Other,
        }
    }

    /// Start the shell for someone to type into, with `args` of their own.
    /// `scripts` is where [`write_scripts`] put them.
    pub fn interactive(self, args: &[String], scripts: &Path) -> Start {
        let mut start = Start {
            args: args.to_vec(),
            ..Start::default()
        };
        // Arguments that say what to run, or what to read first, are the
        // user's to choose: the shell runs as they say.
        let own_way = |flags: &[&str]| {
            args.iter()
                .any(|arg| flags.iter().any(|flag| arg.eq_ignore_ascii_case(flag)))
        };
        match self {
            Self::PowerShell => {
                if !own_way(&[
                    "-command",
                    "-c",
                    "-file",
                    "-f",
                    "-encodedcommand",
                    "-noexit",
                ]) {
                    if !own_way(&["-nologo"]) {
                        start.args.push("-NoLogo".into());
                    }
                    start.args.push("-NoExit".into());
                    start.args.push("-Command".into());
                    start.args.push(POWERSHELL.into());
                    start.marks = true;
                }
            }
            Self::Bash => {
                if own_way(&["--init-file", "--rcfile", "--norc", "-c", "--posix"]) {
                    return start;
                }
                // A login shell reads no init file, so the script reads
                // the login profile in its place.
                let login = |arg: &String| arg == "--login" || arg == "-l";
                if start.args.iter().any(login) {
                    start.args.retain(|arg| !login(arg));
                    start.env.push((BASH_LOGIN.into(), "1".into()));
                }
                let file = scripts.join(BASH_FILE);
                // Long options come before short ones.
                start.args.insert(0, file.to_string_lossy().into_owned());
                start.args.insert(0, "--init-file".into());
                start.marks = true;
            }
            Self::Cmd => {
                start.env.push(("PROMPT".into(), CMD_PROMPT.into()));
                start.marks = true;
            }
            Self::Other => {}
        }
        start
    }

    /// Start the shell to run `command` and end with its exit code.
    pub fn running(self, command: &str) -> Start {
        let args: Vec<String> = match self {
            Self::PowerShell => vec![
                "-NoLogo".into(),
                "-Command".into(),
                format!(
                    "{command}\nif ($?) {{ exit 0 }}\nif ($LASTEXITCODE) {{ exit $LASTEXITCODE }}\nexit 1"
                ),
            ],
            Self::Bash => vec!["--login".into(), "-c".into(), command.into()],
            Self::Cmd => vec!["/d".into(), "/c".into(), command.into()],
            Self::Other => vec!["-l".into(), "-c".into(), command.into()],
        };
        Start {
            args,
            ..Start::default()
        }
    }
}

/// What a shell is called, for people: `PowerShell`, `bash`, `zsh`.
pub fn name(program: &Path) -> String {
    match ShellKind::of(program) {
        ShellKind::PowerShell => "PowerShell".into(),
        _ => stem(program),
    }
}

/// The program's file name in lower case, without `.exe`.
fn stem(program: &Path) -> String {
    let name = program
        .file_name()
        .map(|name| name.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    name.strip_suffix(".exe").map(str::to_owned).unwrap_or(name)
}

/// The arguments a shell starts with when the user gives none: elsewhere
/// than on Windows, terminals run login shells.
pub fn default_args(kind: ShellKind) -> Vec<String> {
    if cfg!(windows) || kind == ShellKind::Cmd {
        Vec::new()
    } else {
        vec!["-l".into()]
    }
}

/// Put the scripts shells start with in the folder `scripts`.
pub fn write_scripts(scripts: &Path) -> io::Result<()> {
    std::fs::create_dir_all(scripts)?;
    let file = scripts.join(BASH_FILE);
    if std::fs::read_to_string(&file).is_ok_and(|text| text == BASH) {
        return Ok(());
    }
    std::fs::write(file, BASH)
}

/// The user's own shell: `find` looks a program up on `PATH`.
pub fn system_default(find: impl Fn(&str) -> Option<PathBuf>) -> PathBuf {
    if cfg!(windows) {
        // PowerShell 7 where it is installed, else the one Windows has.
        find("pwsh.exe")
            .or_else(|| find("powershell.exe"))
            .unwrap_or_else(|| "powershell.exe".into())
    } else {
        std::env::var_os("SHELL")
            .filter(|shell| !shell.is_empty())
            .map_or_else(|| "/bin/sh".into(), PathBuf::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(args: &[&str]) -> Vec<String> {
        args.iter().map(|arg| (*arg).to_owned()).collect()
    }

    #[test]
    fn a_shell_is_known_by_its_program() {
        for (program, kind, called) in [
            ("/usr/bin/bash", ShellKind::Bash, "bash"),
            ("pwsh.EXE", ShellKind::PowerShell, "PowerShell"),
            ("/x/powershell.exe", ShellKind::PowerShell, "PowerShell"),
            ("cmd.exe", ShellKind::Cmd, "cmd"),
            ("/bin/zsh", ShellKind::Other, "zsh"),
        ] {
            assert_eq!(ShellKind::of(Path::new(program)), kind, "{program}");
            assert_eq!(name(Path::new(program)), called);
        }
    }

    #[test]
    fn a_login_bash_reads_its_profile_through_the_script() {
        let scripts = Path::new("scripts");
        let file = scripts.join(BASH_FILE).to_string_lossy().into_owned();
        let start = ShellKind::Bash.interactive(&args(&["--login", "-i"]), scripts);
        assert_eq!(start.args, args(&["--init-file", &file, "-i"]));
        assert_eq!(start.env, [(BASH_LOGIN.to_owned(), "1".to_owned())]);
        let start = ShellKind::Bash.interactive(&[], scripts);
        assert_eq!(start.args, args(&["--init-file", &file]));
        assert!(start.env.is_empty());
    }

    #[test]
    fn a_shell_told_what_to_run_runs_that() {
        for (kind, own) in [
            (ShellKind::Bash, args(&["--rcfile", "mine"])),
            (ShellKind::PowerShell, args(&["-File", "mine.ps1"])),
            (ShellKind::Other, args(&["-l"])),
        ] {
            let start = kind.interactive(&own, Path::new("scripts"));
            assert_eq!(start.args, own);
            assert!(start.env.is_empty());
        }
        let start = ShellKind::PowerShell.interactive(&args(&["-NoProfile"]), Path::new("s"));
        assert_eq!(
            start.args[..4],
            args(&["-NoProfile", "-NoLogo", "-NoExit", "-Command"])
        );
    }

    /// Double quotes would need care on a Windows command line.
    #[test]
    fn powershells_script_goes_on_a_command_line() {
        assert!(!POWERSHELL.contains('"'));
        assert!(POWERSHELL.len() < 8 * 1024);
    }
}
