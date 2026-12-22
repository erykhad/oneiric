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
//! recorder's threads received or sent them (an `out` line when its reader
//! thread received it, not when the recorder got to it; see
//! `fixtures/claude-code/README.md` for what that guarantees):
//! `{"dir":"in","t_ms":…,"line":…}` (sent to `claude`),
//! `{"dir":"out","t_ms":…,"line":…}` (from its stdout, verbatim), and the
//! recorder's own `spawn` (arguments, and any environment it set),
//! `exit` (code), `stderr` and `note` lines. `t_ms` is milliseconds since
//! the scenario started.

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
            .prefix(scrub::RECORDING_FOLDER)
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

    /// Start `claude` in the sample project with `extra` flags and the
    /// environment variables `env`.
    pub fn spawn(&mut self, extra: &[&str], env: &[(&str, &str)]) -> Result<Process<'_>> {
        Process::start(
            &mut self.recording,
            &self.claude,
            self.project.path(),
            extra,
            env,
        )
    }

    /// The sample project's folder.
    pub fn project(&self) -> &Path {
        self.project.path()
    }

    /// The scrubber for this run: everything identifying known up front
    /// (`identity` and the sample project's path), plus the account
    /// details any `initialize` response carried.
    fn scrubber(&self, identity: &Identity) -> Scrubber {
        let mut s = Scrubber::new();
        let project = self.project.path();
        let mut projects = vec![project.to_path_buf()];
        if let Ok(canonical) = project.canonicalize() {
            projects.push(strip_verbatim(&canonical));
        }
        for path in &projects {
            let text = path.to_string_lossy();
            s.literal(&text, "<project>");
            if let Some(posix) = git_bash(&text) {
                s.literal(&posix, "<project>");
            }
            s.literal(&slug(&text), "<project-slug>");
        }
        if let Some(name) = project.file_name() {
            s.literal(&name.to_string_lossy(), scrub::RECORDING_FOLDER_PLACEHOLDER);
        }
        for account in account_strings(&self.recording.lines()) {
            s.literal(&account, "<account>");
        }
        identity.add_to(&mut s);
        s
    }

    /// The recording, scrubbed and checked, as file contents.
    pub fn scrubbed(&self, identity: &Identity) -> Result<String> {
        let lines = self.recording.lines();
        let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
        let mut scrubber = self.scrubber(identity);
        let scrubbed = scrubber.file(&lines)?;
        checked(&scrubber, scrubbed)
    }
}

/// `lines` (scrubbed by `scrubber`) as file contents, if the final check
/// ([`Scrubber::leaks_in`]) finds nothing in them.
fn checked(scrubber: &Scrubber, lines: Vec<String>) -> Result<String> {
    const SHOWN: usize = 20;
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    let found = scrubber.leaks_in(&refs);
    if !found.is_empty() {
        let more = found.len().saturating_sub(SHOWN);
        let mut list = found.into_iter().take(SHOWN).collect::<Vec<_>>().join("; ");
        if more > 0 {
            list.push_str(&format!("; and {more} more"));
        }
        bail!("scrubbing left something identifying (add a rule, or --hide a word): {list}");
    }
    Ok(to_file(lines))
}

fn to_file(lines: Vec<String>) -> String {
    let mut out = String::new();
    for line in lines {
        out.push_str(&line);
        out.push('\n');
    }
    out
}

/// Who and where the recorder runs: what every recording hides.
#[derive(Debug, Default, Clone)]
pub struct Identity {
    /// The home folder (`<home>`, also as Git Bash writes it, and
    /// `<home-slug>`).
    pub home: Option<String>,
    /// The OS username and account name (`<user>`).
    pub users: Vec<String>,
    /// The machine's host and device names (`<host>`).
    pub hosts: Vec<String>,
    /// Full names: the OS account's, `git config user.name` (`<real-name>`,
    /// whole and each word).
    pub names: Vec<String>,
    /// Email addresses: `git config user.email` (each word of the local
    /// part as `<real-name>`; any whole address is replaced by shape).
    pub emails: Vec<String>,
    /// Anything else to hide, from `--hide` (`<hidden>`, whole and each
    /// word).
    pub hidden: Vec<String>,
}

impl Identity {
    /// This machine's identity, plus the `hidden` words. Takes the names
    /// from the OS account and from git, since an OS account often has no
    /// full name while git's settings do.
    pub fn of_this_machine(hidden: Vec<String>) -> Self {
        Self {
            home: home().map(|home| home.to_string_lossy().into_owned()),
            users: [whoami::username(), whoami::account()]
                .into_iter()
                .flatten()
                .collect(),
            hosts: [whoami::hostname(), whoami::devicename()]
                .into_iter()
                .flatten()
                .collect(),
            names: whoami::realname()
                .ok()
                .into_iter()
                .chain(git_config("user.name"))
                .collect(),
            emails: git_config("user.email").into_iter().collect(),
            hidden,
        }
    }

    /// Give each part its placeholder in `s`. Each text is also hidden in
    /// lower and upper case (for letters ASCII case folding misses, such
    /// as `Ł`) and folded to ASCII (`Łęcka` as `Lecka`), as a name is
    /// often spelled without its diacritics.
    pub fn add_to(&self, s: &mut Scrubber) {
        if let Some(home) = &self.home {
            s.literal(home, "<home>");
            if let Some(posix) = git_bash(home) {
                s.literal(&posix, "<home>");
            }
            s.literal(&slug(home), "<home-slug>");
        }
        for name in &self.names {
            add_forms(s, name, "<real-name>");
        }
        for user in &self.users {
            add_forms(s, user, "<user>");
        }
        for host in &self.hosts {
            add_forms(s, host, "<host>");
        }
        // After the usernames, which keeps `<user>` where a word is both.
        for name in &self.names {
            add_words(s, name, "<real-name>");
        }
        for email in &self.emails {
            let local = email.split('@').next().unwrap_or_default();
            for word in words(local) {
                add_forms(s, word, "<real-name>");
            }
        }
        for hidden in &self.hidden {
            add_forms(s, hidden, "<hidden>");
            add_words(s, hidden, "<hidden>");
        }
    }
}

/// The value of a git setting, if git is there and has it.
fn git_config(key: &str) -> Option<String> {
    let finished = Spawn::background("git")
        .args(["config", "--get", key])
        .run()
        .ok()?;
    let value = String::from_utf8_lossy(&finished.stdout).trim().to_owned();
    (finished.success() && !value.is_empty()).then_some(value)
}

/// `text` as `placeholder`, as given, in lower and upper case, and folded
/// to ASCII.
fn add_forms(s: &mut Scrubber, text: &str, placeholder: &str) {
    for form in [
        text.to_owned(),
        text.to_lowercase(),
        text.to_uppercase(),
        fold_ascii(text),
    ] {
        s.literal(&form, placeholder);
    }
}

/// Each whitespace-separated part of `text` and each of its [`words`], in
/// every form [`add_forms`] gives.
fn add_words(s: &mut Scrubber, text: &str, placeholder: &str) {
    for part in text.split_whitespace() {
        add_forms(s, part, placeholder);
    }
    for word in words(text) {
        add_forms(s, word, placeholder);
    }
}

/// The runs of letters and digits in `text` of three or more characters
/// (shorter ones would match too much).
fn words(text: &str) -> Vec<&str> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| word.chars().count() >= 3)
        .collect()
}

/// `text` with the letters of Latin-1 and Latin Extended-A folded to ASCII:
/// diacritics dropped (`ł` as `l`), ligatures spelled out (`æ` as `ae`,
/// `ß` as `ss`). Other characters are kept.
fn fold_ascii(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match fold_char(c) {
            Some(ascii) => out.push_str(ascii),
            None => out.push(c),
        }
    }
    out
}

fn fold_char(c: char) -> Option<&'static str> {
    Some(match c {
        'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' | 'Ā' | 'Ă' | 'Ą' => "A",
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => "a",
        'Æ' => "AE",
        'æ' => "ae",
        'Ç' | 'Ć' | 'Ĉ' | 'Ċ' | 'Č' => "C",
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => "c",
        'Ð' | 'Ď' | 'Đ' => "D",
        'ð' | 'ď' | 'đ' => "d",
        'È' | 'É' | 'Ê' | 'Ë' | 'Ē' | 'Ĕ' | 'Ė' | 'Ę' | 'Ě' => "E",
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => "e",
        'Ĝ' | 'Ğ' | 'Ġ' | 'Ģ' => "G",
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => "g",
        'Ĥ' | 'Ħ' => "H",
        'ĥ' | 'ħ' => "h",
        'Ì' | 'Í' | 'Î' | 'Ï' | 'Ĩ' | 'Ī' | 'Ĭ' | 'Į' | 'İ' => "I",
        'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => "i",
        'Ĳ' => "IJ",
        'ĳ' => "ij",
        'Ĵ' => "J",
        'ĵ' => "j",
        'Ķ' => "K",
        'ķ' | 'ĸ' => "k",
        'Ĺ' | 'Ļ' | 'Ľ' | 'Ŀ' | 'Ł' => "L",
        'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' => "l",
        'Ñ' | 'Ń' | 'Ņ' | 'Ň' | 'Ŋ' => "N",
        'ñ' | 'ń' | 'ņ' | 'ň' | 'ŉ' | 'ŋ' => "n",
        'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ø' | 'Ō' | 'Ŏ' | 'Ő' => "O",
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => "o",
        'Œ' => "OE",
        'œ' => "oe",
        'Ŕ' | 'Ŗ' | 'Ř' => "R",
        'ŕ' | 'ŗ' | 'ř' => "r",
        'Ś' | 'Ŝ' | 'Ş' | 'Š' => "S",
        'ś' | 'ŝ' | 'ş' | 'š' | 'ſ' => "s",
        'ß' => "ss",
        'Ţ' | 'Ť' | 'Ŧ' => "T",
        'ţ' | 'ť' | 'ŧ' => "t",
        'Þ' => "TH",
        'þ' => "th",
        'Ù' | 'Ú' | 'Û' | 'Ü' | 'Ũ' | 'Ū' | 'Ŭ' | 'Ů' | 'Ű' | 'Ų' => "U",
        'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => "u",
        'Ŵ' => "W",
        'ŵ' => "w",
        'Ý' | 'Ŷ' | 'Ÿ' => "Y",
        'ý' | 'ÿ' | 'ŷ' => "y",
        'Ź' | 'Ż' | 'Ž' => "Z",
        'ź' | 'ż' | 'ž' => "z",
        _ => return None,
    })
}

/// A Windows path as Git Bash writes it: `C:\a\b` as `/c/a/b`.
fn git_bash(path: &str) -> Option<String> {
    let mut chars = path.chars();
    let drive = chars.next().filter(char::is_ascii_alphabetic)?;
    let rest = chars.as_str().strip_prefix(':')?;
    if !rest.starts_with('\\') {
        return None;
    }
    Some(format!(
        "/{}{}",
        drive.to_ascii_lowercase(),
        rest.replace('\\', "/")
    ))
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
fn account_strings(lines: &[String]) -> Vec<String> {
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
    for line in lines {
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
        // A process tree needs an absolute program path.
        return Ok(std::path::absolute(path)?);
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

/// Run `scenario` and write its scrubbed recording to `dir`, hiding
/// `identity`. A scenario that fails still writes what it recorded, ending
/// with a note saying why. A recording the final check finds anything
/// identifying in is not written.
pub fn record(
    claude: &Path,
    scenario: &scenarios::Scenario,
    dir: &Path,
    identity: &Identity,
) -> Result<PathBuf> {
    let mut run = Run::new(claude)?;
    let outcome = (scenario.run)(&mut run);
    if let Err(err) = &outcome {
        run.recording
            .note(&format!("scenario did not complete: {err:#}"));
    }
    let contents = run.scrubbed(identity)?;
    std::fs::create_dir_all(dir)?;
    let path = dir.join(format!("{}.jsonl", scenario.name));
    std::fs::write(&path, contents)?;
    outcome.map(|()| path)
}

/// Scrub a recording file again in place, with the current rules and
/// `identity` (but not the sample project's path or the account, which
/// only the run that recorded it knew): for after a rule was added.
/// Placeholders already in the file keep their numbers, and new ones are
/// numbered after them. The file is left as it was if the final check
/// finds anything identifying.
pub fn rescrub(path: &Path, identity: &Identity) -> Result<()> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let mut s = Scrubber::new();
    identity.add_to(&mut s);
    s.seed(&text);
    let lines: Vec<&str> = text.lines().collect();
    let scrubbed = s.file(&lines)?;
    let out = checked(&s, scrubbed).with_context(|| path.display().to_string())?;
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
        let lines = [
            r#"{"dir":"out","line":{"type":"control_response","response":{"subtype":"success","request_id":"req_1","response":{"account":{"email":"a@b.co","organization":"Acme","subscriptionType":"max"}}}}}"#.to_owned(),
            r#"{"dir":"in","line":{"type":"user"}}"#.to_owned(),
        ];
        let mut found = account_strings(&lines);
        found.sort();
        assert_eq!(found, ["Acme", "a@b.co"]);
    }

    #[test]
    fn git_bash_paths_drop_the_colon_and_turn_the_slashes() {
        assert_eq!(
            git_bash(r"C:\Users\Ada\Temp\x").as_deref(),
            Some("/c/Users/Ada/Temp/x")
        );
        assert_eq!(git_bash("/tmp/x"), None);
        let mut s = Scrubber::new();
        s.literal(r"C:\Users\Ada\Temp\x", "<project>");
        s.literal("/c/Users/Ada/Temp/x", "<project>");
        assert_eq!(
            s.line(r#"{"c":"cd /c/users/ada/Temp/x/src && ls"}"#),
            r#"{"c":"cd <project>/src && ls"}"#
        );
    }

    /// A made-up identity: the OS account has no full name, as on many
    /// Windows accounts; git knows it.
    fn identity() -> Identity {
        Identity {
            home: Some(r"C:\Users\zofia".to_owned()),
            users: vec!["zofia".to_owned()],
            hosts: vec!["ZW-LAPTOP".to_owned()],
            names: vec!["Zofia Wróbel-Łęcka".to_owned()],
            emails: vec!["z.wrobel42@example.org".to_owned()],
            hidden: vec!["Kraków".to_owned()],
        }
    }

    #[test]
    fn each_word_of_a_name_is_hidden_also_folded_to_ascii() {
        let mut s = Scrubber::new();
        identity().add_to(&mut s);
        assert_eq!(
            s.line(r#"{"a":"zofia","b":"WRÓBEL wrote","c":"\u0142\u0119cka","d":"Zofia Wróbel-Łęcka","e":"git log: Wrobel-Lecka","f":"wrobel"}"#),
            r#"{"a":"<user>","b":"<real-name> wrote","c":"<real-name>","d":"<real-name>","e":"git log: <real-name>","f":"<real-name>"}"#
        );
    }

    #[test]
    fn an_email_local_part_and_hidden_words_are_hidden() {
        let mut s = Scrubber::new();
        identity().add_to(&mut s);
        assert_eq!(
            s.line(r#"{"a":"wrobel42 and z.wrobel42","b":"in Krakow, KRAKÓW","c":"on ZW-LAPTOP"}"#),
            r#"{"a":"<real-name> and z.<real-name>","b":"in <hidden>, <hidden>","c":"on <host>"}"#
        );
    }

    #[test]
    fn the_home_folder_is_hidden_in_its_git_bash_form_too() {
        let mut s = Scrubber::new();
        identity().add_to(&mut s);
        assert_eq!(
            s.line(r#"{"a":"C:\\Users\\zofia\\x","b":"/c/Users/zofia/x","c":"C--Users-zofia-x"}"#),
            r#"{"a":"<home>\\x","b":"<home>/x","c":"<home-slug>-x"}"#
        );
    }

    #[test]
    fn folding_strips_diacritics_and_spells_out_ligatures() {
        assert_eq!(
            fold_ascii("Łęcka Æsir Straße Đorđe"),
            "Lecka AEsir Strasse Dorde"
        );
        assert_eq!(fold_ascii("中文"), "中文");
    }

    #[test]
    fn words_are_runs_of_three_or_more_letters_or_digits() {
        assert_eq!(
            words("z.wrobel42 Jo Wróbel-Łęcka"),
            ["wrobel42", "Wróbel", "Łęcka"]
        );
    }
}
