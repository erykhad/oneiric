//! Recording what the real Claude Code CLI sends and receives over
//! stream-json and its control protocol, as golden transcripts for the
//! future Claude adapter and replay provider. `record-claude` (binary)
//! runs it; `fixtures/claude-code/README.md` says how.
//!
//! - [`session`]: one `claude` process, every line in both directions
//!   recorded.
//! - [`scenarios`]: what each recording does.
//! - [`scrub`]: what is replaced before a recording is written.
//!
//! A recording file holds one JSON object per line, in the order the
//! recorder saw them: `{"dir":"in","line":…}` (sent to `claude`),
//! `{"dir":"out","line":…}` (from its stdout, verbatim), and the
//! recorder's own `spawn` (arguments), `exit` (code), `stderr` and `note`
//! lines.

pub mod scenarios;
pub mod scrub;
pub mod session;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use oneiric_process::Spawn;
use serde_json::Value;

use crate::claude_record::scrub::Scrubber;
use crate::claude_record::session::{Process, Recording};

/// The model scenarios run on unless they need another: the cheapest.
pub const MODEL: &str = "haiku";

/// The sample project every scenario starts in, as (path, contents).
pub const SAMPLE_PROJECT: [(&str, &str); 2] = [
    (
        "README.md",
        "# Sample\n\nA tiny project used to record Claude Code transcripts.\n",
    ),
    (
        "src/lib.rs",
        "pub fn greet(name: &str) -> String {\n    format!(\"Hello, {name}!\")\n}\n",
    ),
];

/// One scenario's run: a fresh sample project and the recording.
pub struct Run {
    claude: PathBuf,
    project: tempfile::TempDir,
    pub recording: Recording,
}

impl Run {
    fn new(claude: &Path) -> Result<Self> {
        let project = tempfile::Builder::new()
            .prefix("oneiric-claude-recording-")
            .tempdir()
            .context("creating the sample project")?;
        for (path, contents) in SAMPLE_PROJECT {
            let path = project.path().join(path);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(path, contents)?;
        }
        Ok(Self {
            claude: claude.to_owned(),
            project,
            recording: Recording::default(),
        })
    }

    /// Start `claude` in the sample project with `extra` flags.
    pub fn spawn(&mut self, extra: &[&str]) -> Result<Process<'_>> {
        Process::start(
            &mut self.recording,
            &self.claude,
            self.project.path(),
            extra,
        )
    }

    /// The sample project's folder.
    pub fn project(&self) -> &Path {
        self.project.path()
    }

    /// The scrubber for this run: everything identifying known up front,
    /// plus the account details any `initialize` response carried.
    fn scrubber(&self) -> Scrubber {
        let mut s = Scrubber::new();
        let project = self.project.path();
        let mut projects = vec![project.to_path_buf()];
        if let Ok(canonical) = project.canonicalize() {
            projects.push(strip_verbatim(&canonical));
        }
        for path in &projects {
            let text = path.to_string_lossy();
            s.literal(&text, "<project>");
            s.literal(&slug(&text), "<project-slug>");
        }
        if let Some(name) = project.file_name() {
            s.literal(&name.to_string_lossy(), "sample-project");
        }
        for account in account_strings(&self.recording) {
            s.literal(&account, "<account>");
        }
        add_identity(&mut s);
        s
    }

    /// The recording, scrubbed, as file contents.
    pub fn scrubbed(&self) -> String {
        let mut s = self.scrubber();
        let mut out = String::new();
        for line in &self.recording.lines {
            out.push_str(&s.line(line));
            out.push('\n');
        }
        out
    }
}

/// Add who and where the recorder runs: the home folder, the user's
/// names and the machine's names.
pub fn add_identity(s: &mut Scrubber) {
    if let Some(home) = home() {
        let home = home.to_string_lossy();
        s.literal(&home, "<home>");
        s.literal(&slug(&home), "<home-slug>");
    }
    if let Ok(name) = whoami::realname() {
        s.literal(&name, "<real-name>");
    }
    for name in [whoami::username(), whoami::account()]
        .into_iter()
        .flatten()
    {
        s.literal(&name, "<user>");
    }
    for name in [whoami::hostname(), whoami::devicename()]
        .into_iter()
        .flatten()
    {
        s.literal(&name, "<host>");
    }
}

fn home() -> Option<std::ffi::OsString> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
}

/// `\\?\C:\…` as `C:\…`.
fn strip_verbatim(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) => PathBuf::from(rest),
        None => path.to_path_buf(),
    }
}

/// A path as Claude Code names its project folder: every character that
/// is not an ASCII letter or digit becomes `-`.
fn slug(path: &str) -> String {
    path.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// Account fields that are not identifying (kinds, not names).
const ACCOUNT_KINDS: [&str; 4] = [
    "subscriptionType",
    "apiKeySource",
    "tokenSource",
    "apiProvider",
];

/// Every string in the `account` of an `initialize` response, except the
/// kinds in [`ACCOUNT_KINDS`].
fn account_strings(recording: &Recording) -> Vec<String> {
    fn collect(value: &Value, key: Option<&str>, out: &mut Vec<String>) {
        match value {
            Value::String(text) if !key.is_some_and(|k| ACCOUNT_KINDS.contains(&k)) => {
                out.push(text.clone());
            }
            Value::Array(items) => items.iter().for_each(|v| collect(v, key, out)),
            Value::Object(map) => map.iter().for_each(|(k, v)| collect(v, Some(k), out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    for line in &recording.lines {
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let account = &record["line"]["response"]["response"]["account"];
        if record["dir"] == "out" && !account.is_null() {
            collect(account, None, &mut out);
        }
    }
    out
}

/// The `claude` to record: `explicit` if given, else the native binary on
/// `PATH` (or in `~/.local/bin`, where the native installer puts it).
/// Never a `.cmd` or `.bat` wrapper, whose arguments cmd.exe would parse.
pub fn find_claude(explicit: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(path) = explicit {
        refuse_wrapper(&path)?;
        if !path.is_file() {
            bail!("{} is not a file", path.display());
        }
        return Ok(path);
    }
    let name = if cfg!(windows) {
        "claude.exe"
    } else {
        "claude"
    };
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default();
    if let Some(home) = home() {
        dirs.push(PathBuf::from(home).join(".local").join("bin"));
    }
    dirs.into_iter()
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
        .with_context(|| format!("no native {name} on PATH; pass --claude <path>"))
}

fn refuse_wrapper(path: &Path) -> Result<()> {
    let extension = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase());
    if matches!(extension.as_deref(), Some("cmd" | "bat")) {
        bail!(
            "{} is a cmd.exe wrapper; pass the native claude binary",
            path.display()
        );
    }
    Ok(())
}

/// The CLI's version, from `claude --version` (`2.1.352 (Claude Code)`).
pub fn claude_version(claude: &Path) -> Result<String> {
    let finished = Spawn::background(claude).arg("--version").run()?;
    if !finished.success() {
        bail!("claude --version failed");
    }
    let text = String::from_utf8_lossy(&finished.stdout);
    let version = text.split_whitespace().next().unwrap_or_default();
    if version.is_empty()
        || !version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
    {
        bail!("unexpected claude --version output: {text}");
    }
    Ok(version.to_owned())
}

/// Run `scenario` and write its scrubbed recording to `dir`. A scenario
/// that fails still writes what it recorded, ending with a note saying why.
pub fn record(claude: &Path, scenario: &scenarios::Scenario, dir: &Path) -> Result<PathBuf> {
    let mut run = Run::new(claude)?;
    let outcome = (scenario.run)(&mut run);
    if let Err(err) = &outcome {
        run.recording
            .note(&format!("scenario did not complete: {err:#}"));
    }
    std::fs::create_dir_all(dir)?;
    let path = dir.join(format!("{}.jsonl", scenario.name));
    std::fs::write(&path, run.scrubbed())?;
    outcome.map(|()| path)
}

/// Scrub a recording file again in place, with the current rules and
/// this machine's identity (but not the sample project's path or the
/// account, which only the run that recorded it knew): for after a rule
/// was added. Placeholders already in the file keep their numbers.
pub fn rescrub(path: &Path) -> Result<()> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let mut s = Scrubber::new();
    add_identity(&mut s);
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        out.push_str(&s.line(line));
        out.push('\n');
    }
    std::fs::write(path, out).with_context(|| format!("writing {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrappers_are_refused() {
        assert!(refuse_wrapper(Path::new(r"C:\npm\claude.cmd")).is_err());
        assert!(refuse_wrapper(Path::new(r"C:\npm\CLAUDE.BAT")).is_err());
        assert!(refuse_wrapper(Path::new(r"C:\bin\claude.exe")).is_ok());
        assert!(refuse_wrapper(Path::new("/usr/local/bin/claude")).is_ok());
    }

    #[test]
    fn slugs_replace_every_non_alphanumeric() {
        assert_eq!(slug(r"C:\Users\a.b\x y"), "C--Users-a-b-x-y");
    }

    #[test]
    fn account_strings_come_from_initialize_responses() {
        let recording = Recording {
            lines: vec![
                r#"{"dir":"out","line":{"type":"control_response","response":{"subtype":"success","request_id":"req_1","response":{"account":{"email":"a@b.co","organization":"Acme","subscriptionType":"max"}}}}}"#.to_owned(),
                r#"{"dir":"in","line":{"type":"user"}}"#.to_owned(),
            ],
        };
        let mut found = account_strings(&recording);
        found.sort();
        assert_eq!(found, ["Acme", "a@b.co"]);
    }
}
