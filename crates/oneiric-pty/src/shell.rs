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
/// It does not say when a command starts either ([`crate::Screen::entered`]).
const CMD_PROMPT: &str = "$e]133;D$e\\$e]133;A$e\\$e]9;9;$P$e\\$P$G$e]133;B$e\\";
/// Holds what cmd is to run ([`ShellKind::running`]).
const CMD_LINE: &str = "ONEIRIC_COMMAND";
/// Shift+Enter, pressed and released, as Windows' consoles read keys in
/// full (`win32-input-mode`): it adds a line in PowerShell.
const SHIFT_ENTER: &str = "\x1b[13;28;13;1;16;1_\x1b[13;28;13;0;16;1_";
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
            Self::Cmd => vec!["/d".into(), "/c".into(), format!("%{CMD_LINE}%")],
            Self::Other => vec!["-l".into(), "-c".into(), command.into()],
        };
        let env = match self {
            Self::Cmd => vec![(CMD_LINE.into(), cmd_line(command))],
            _ => Vec::new(),
        };
        Start {
            args,
            env,
            marks: false,
        }
    }

    /// Whether a command of several lines can be typed at its prompt
    /// without running the first ones.
    pub fn takes_lines(self) -> bool {
        self != Self::Cmd
    }

    /// Whether, of a shell that marks its prompts, it says when a command
    /// starts too, not only that it waits for one.
    pub fn says_when_it_starts(self) -> bool {
        self != Self::Cmd
    }

    /// What to send the shell to have `text` typed at its prompt, not run.
    /// `takes_pastes`: it asked for pastes to be marked
    /// ([`crate::Screen::takes_pastes`]). Nothing in it but text and line
    /// breaks is typed: any other key does something.
    pub fn typing(self, text: &str, takes_pastes: bool) -> String {
        let text = text.trim_end().replace("\r\n", "\n");
        let is_text = |c: &char| !c.is_control() || matches!(c, '\n' | '\t');
        let text: String = text.chars().filter(is_text).collect();
        if !text.contains(['\n', '\t']) {
            return text;
        }
        match self {
            Self::PowerShell => text.replace('\t', "    ").replace('\n', SHIFT_ENTER),
            _ if takes_pastes => format!("\x1b[200~{}\x1b[201~", text.replace('\n', "\r")),
            // Ctrl+V has the next key taken as text, in every line editor
            // of old.
            _ => text.replace('\t', "\x16\t").replace('\n', "\x16\n"),
        }
    }
}

/// A command line for cmd that has another cmd run `command`, its exit code
/// passed on. It reaches the first as a variable, since a program started
/// with it as an argument gets its quotes spelled as cmd does not read them;
/// and it goes to a second, since a variable's own `%NAME%` are not
/// replaced.
fn cmd_line(command: &str) -> String {
    let shell = std::env::var("ComSpec").unwrap_or_else(|_| "cmd.exe".into());
    // A line break ends what cmd reads.
    let lines: Vec<&str> = command
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let mut out = format!("\"{shell}\" /d /s /c ^\"");
    // The first cmd is to act on none of it.
    for c in lines.join(" & ").chars() {
        if "()%!^\"<>&|".contains(c) {
            out.push('^');
        }
        out.push(c);
    }
    out + "^\""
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

    #[test]
    fn a_command_is_typed_without_running_a_line_of_it() {
        let text = "cat <<E\r\n\ta\x03\nE\n";
        let bash = ShellKind::Bash;
        assert_eq!(bash.typing("ls -l\n", true), "ls -l");
        assert_eq!(bash.typing(text, true), "\x1b[200~cat <<E\r\ta\rE\x1b[201~");
        assert_eq!(bash.typing(text, false), "cat <<E\x16\n\x16\ta\x16\nE");
        let typed = ShellKind::PowerShell.typing("a\nb", true);
        assert_eq!(typed, format!("a{SHIFT_ENTER}b"));
        assert!(!ShellKind::Cmd.takes_lines());
    }

    /// Double quotes would need care on a Windows command line.
    #[test]
    fn powershells_script_goes_on_a_command_line() {
        assert!(!POWERSHELL.contains('"'));
        assert!(POWERSHELL.len() < 8 * 1024);
    }
}
