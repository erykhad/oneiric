//! A commit message for a working folder's changes (ADR 0016), or the
//! title and description of a branch's pull request (ADR 0019), drafted
//! by a small model through the user's own `claude`: one print-mode run
//! with no tools, no session saved and no MCP servers, the changes on
//! stdin, and one JSON result on stdout. It uses the login `claude`
//! already has; nothing is sent anywhere else.

use std::ffi::OsString;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::time::Duration;

use oneiric_process::Spawn;
use serde_json::Value;

use crate::binary::{Claude, FindError, RunError, VersionError, run_tree};
use crate::config::ConfigFeed;
use crate::spawn::with_env;

/// The model that drafts: the CLI's alias for the latest Haiku, small and
/// cheap, which is enough to summarise a diff; the alias follows new
/// releases without a change here.
pub const DRAFT_MODEL: &str = "haiku";

/// How long a draft may take before its `claude` is killed.
pub const DRAFT_TIMEOUT: Duration = Duration::from_secs(90);

/// How many untracked files the prompt names; the rest are counted.
const UNTRACKED_LISTED: usize = 200;

/// What the model is told, as its whole system prompt (it replaces Claude
/// Code's own, which is for an agent with tools).
pub(crate) const INSTRUCTIONS: &str = "You write git commit messages for the changes you are given. \
Reply with the commit message and nothing else, as plain text: a subject line of at most 72 \
characters in the imperative mood (\"Add\", \"Fix\", not \"Added\" or \"Adds\") with no period at \
the end; then a blank line; then a short body of one to a few sentences, wrapped at 72 \
characters, saying why the change was made and what a reviewer should know. Leave the body out \
only for a trivial change. Use no Markdown, code fences, quotes or labels such as \"Subject:\". \
Add no trailers such as Co-Authored-By or Signed-off-by, and do not mention AI or who wrote the \
change. When recent commit subjects of the repository are given, follow their conventions, such \
as a prefix like \"feat:\" or a scope, and their capitalisation, within the same limits.";

/// What the model is told when it writes a pull request: its whole
/// system prompt, as for a commit message.
pub(crate) const PULL_REQUEST_INSTRUCTIONS: &str = "You write the title and description of a \
GitHub pull request for the branch you are given. Reply with the title on the first line, then a \
blank line, then the description, and nothing else. The title is at most 72 characters, says \
what the change does in the imperative mood (\"Add\", \"Fix\"), and has no period at the end \
and no prefix such as \"Title:\". The description is GitHub Markdown: a \"## Summary\" section \
of a few bullet points saying what changed and why, then a \"## Testing\" section only when the \
commits or changes show how it was tested. Keep it short and factual; do not invent tests, \
issues or numbers. Use no code fence around the reply. Do not mention AI or who wrote the \
change, and add no trailers such as Co-Authored-By.";

/// What a branch's pull request would hold, as the daemon read it from
/// git: its commits since it left the base branch and its changes since
/// then, uncommitted ones included.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BranchToDescribe {
    /// The branch it would merge into.
    pub base: String,
    /// The branch's commits' messages, oldest first.
    pub commits: Vec<String>,
    /// The summary of changed tracked files, whole.
    pub stat: String,
    /// Their changes, as a unified diff, maybe cut.
    pub diff: String,
    /// Whether `diff` was cut.
    pub truncated: bool,
    /// Untracked files that are not ignored.
    pub untracked: Vec<String>,
}

/// What a commit would hold, as the daemon read it from git.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChangesToDescribe {
    /// The summary of changed tracked files (`git diff --stat`), whole.
    pub stat: String,
    /// Their changes, as a unified diff, maybe cut.
    pub diff: String,
    /// Whether `diff` was cut.
    pub truncated: bool,
    /// Untracked files that are not ignored.
    pub untracked: Vec<String>,
    /// The repository's latest commit subjects, newest first, for its
    /// style.
    pub recent_subjects: Vec<String>,
}

/// A drafted commit message, or a pull request's text: `subject` is then
/// its title and `body` its description.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitMessage {
    /// The first line.
    pub subject: String,
    /// What follows the blank line after it; empty if nothing does.
    pub body: String,
}

/// Why no commit message was drafted.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DraftError {
    #[error(transparent)]
    NotFound(#[from] FindError),
    #[error(transparent)]
    Version(#[from] VersionError),
    /// `claude` has no login (or its login was refused): what it said.
    #[error("claude is not signed in ({0}); run claude in a terminal and sign in with /login")]
    NotLoggedIn(String),
    /// `claude` answered with no message.
    #[error("claude wrote nothing")]
    Empty,
    #[error("claude did not finish the draft within {}s", .after.as_secs())]
    TimedOut { after: Duration },
    /// `claude` could not be started.
    #[error("claude could not be started: {0}")]
    Start(String),
    /// `claude` ran and failed: what it said.
    #[error("claude could not draft it: {0}")]
    Failed(String),
}

/// A draft being made.
pub type Drafting = Pin<Box<dyn Future<Output = Result<CommitMessage, DraftError>> + Send>>;

/// Drafts commit messages: the user's own `claude` ([`UsersClaudeDrafter`]),
/// or, behind `test-support`, the fake (`testing::FakeClaude`).
pub trait CommitDrafter: Send + Sync + 'static {
    /// Draft a message for `changes`, running in the working folder `cwd`.
    fn draft(&self, cwd: PathBuf, changes: ChangesToDescribe) -> Drafting;

    /// Draft a pull request's title (`subject`) and description (`body`)
    /// for `branch`, running in the working folder `cwd`.
    fn draft_pull_request(&self, cwd: PathBuf, branch: BranchToDescribe) -> Drafting;
}

/// The user's own `claude`, found again (at the path the settings name as
/// they now are) and its version checked for every draft, as for a
/// thread's run (ADR 0008).
#[derive(Debug, Clone)]
pub struct UsersClaudeDrafter {
    config: ConfigFeed,
}

impl UsersClaudeDrafter {
    pub fn new(config: ConfigFeed) -> Self {
        Self { config }
    }
}

impl UsersClaudeDrafter {
    /// Run a draft's `claude` in `cwd` with `instructions` as its system
    /// prompt and `input` on stdin.
    fn run(&self, cwd: PathBuf, instructions: &'static str, input: String) -> Drafting {
        let explicit = self.config.borrow().path.clone();
        Box::pin(async move {
            let claude = Claude::find(explicit.as_deref())?;
            claude.check_version().await?;
            let spawn = with_env(
                Spawn::background(claude.program())
                    .current_dir(cwd)
                    .args(command_args_with(instructions)),
                &[],
            );
            run_draft(spawn, input, DRAFT_TIMEOUT).await
        })
    }
}

impl CommitDrafter for UsersClaudeDrafter {
    fn draft(&self, cwd: PathBuf, changes: ChangesToDescribe) -> Drafting {
        self.run(cwd, INSTRUCTIONS, prompt(&changes))
    }

    fn draft_pull_request(&self, cwd: PathBuf, branch: BranchToDescribe) -> Drafting {
        self.run(cwd, PULL_REQUEST_INSTRUCTIONS, pull_request_prompt(&branch))
    }
}

/// The flags a draft's `claude` gets, every one in `claude --help` of
/// 2.1.352: print mode with the small model and one JSON result; no tools
/// at all, no session saved to disk, none of the user's MCP servers or
/// slash commands; [`INSTRUCTIONS`] as the system prompt. The changes go
/// on stdin, which has no length limit, unlike a command line.
#[cfg(test)]
pub(crate) fn command_args() -> Vec<OsString> {
    command_args_with(INSTRUCTIONS)
}

/// The same flags, with `instructions` as the system prompt.
pub(crate) fn command_args_with(instructions: &str) -> Vec<OsString> {
    [
        "-p",
        "--model",
        DRAFT_MODEL,
        "--output-format",
        "json",
        "--tools",
        "",
        "--no-session-persistence",
        "--strict-mcp-config",
        "--disable-slash-commands",
        "--system-prompt",
        instructions,
    ]
    .into_iter()
    .map(OsString::from)
    .collect()
}

/// What a draft's `claude` reads on stdin: the repository's recent
/// subjects, then the changes, the summary of files first so a cut diff
/// still names every file.
pub(crate) fn prompt(changes: &ChangesToDescribe) -> String {
    let mut prompt = String::from("Write the commit message for these changes.\n");
    if !changes.recent_subjects.is_empty() {
        prompt.push_str("\nRecent commit subjects in this repository, newest first:\n");
        for subject in &changes.recent_subjects {
            prompt.push_str(subject);
            prompt.push('\n');
        }
    }
    if !changes.stat.trim().is_empty() {
        prompt.push_str("\nChanged files:\n");
        prompt.push_str(changes.stat.trim_end());
        prompt.push('\n');
    }
    if !changes.untracked.is_empty() {
        prompt.push_str("\nNew files:\n");
        for name in changes.untracked.iter().take(UNTRACKED_LISTED) {
            prompt.push_str(name);
            prompt.push('\n');
        }
        let more = changes.untracked.len().saturating_sub(UNTRACKED_LISTED);
        if more > 0 {
            prompt.push_str(&format!("and {more} more\n"));
        }
    }
    if !changes.diff.trim().is_empty() {
        prompt.push_str("\nDiff:\n");
        prompt.push_str(changes.diff.trim_end());
        prompt.push('\n');
        if changes.truncated {
            prompt.push_str(
                "\n[The diff was cut to fit; the list of changed files above is complete.]\n",
            );
        }
    }
    prompt
}

/// What a pull request draft's `claude` reads on stdin: the base, the
/// branch's commits, then its changes, the summary of files first.
pub(crate) fn pull_request_prompt(branch: &BranchToDescribe) -> String {
    let mut prompt = format!(
        "Write the pull request for this branch, which would merge into {}.\n",
        branch.base
    );
    if !branch.commits.is_empty() {
        prompt.push_str("\nIts commits, oldest first:\n");
        for message in &branch.commits {
            prompt.push_str("---\n");
            prompt.push_str(message.trim_end());
            prompt.push('\n');
        }
    }
    let changes = ChangesToDescribe {
        stat: branch.stat.clone(),
        diff: branch.diff.clone(),
        truncated: branch.truncated,
        untracked: branch.untracked.clone(),
        recent_subjects: Vec::new(),
    };
    // The same sections as a commit's, after the first line.
    let described = self::prompt(&changes);
    if let Some((_, sections)) = described.split_once('\n') {
        prompt.push_str(sections);
    }
    prompt
}

/// Run a draft's `claude` (`spawn`, with its flags), give it `input` and
/// read its answer, killing it after `timeout`.
pub(crate) async fn run_draft(
    spawn: Spawn,
    input: String,
    timeout: Duration,
) -> Result<CommitMessage, DraftError> {
    match run_tree(spawn, Some(input), timeout).await {
        Ok(ran) => read_output(&ran.stdout, &ran.stderr, ran.success),
        Err(RunError::TimedOut) => Err(DraftError::TimedOut { after: timeout }),
        Err(RunError::Io(message)) => Err(DraftError::Start(message)),
    }
}

/// The message in what `claude --output-format json` printed: its last
/// `result` object, whose `result` is the reply, or why it failed
/// (`is_error`, with `api_error` naming the cause). Without one, what it
/// printed on stderr, if it failed.
pub(crate) fn read_output(
    stdout: &str,
    stderr: &str,
    succeeded: bool,
) -> Result<CommitMessage, DraftError> {
    let result = stdout.lines().rev().find_map(|line| {
        let value: Value = serde_json::from_str(line.trim()).ok()?;
        (value.get("type")?.as_str()? == "result").then_some(value)
    });
    let Some(result) = result else {
        let said = [stderr.trim(), stdout.trim()]
            .into_iter()
            .find(|said| !said.is_empty());
        return Err(DraftError::Failed(match (succeeded, said) {
            (_, Some(said)) => said.to_owned(),
            (true, None) => "it printed no result".to_owned(),
            (false, None) => "it exited with an error and said nothing".to_owned(),
        }));
    };
    let text = result
        .get("result")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if result.get("is_error").and_then(Value::as_bool) == Some(true) {
        let api_error = result.get("api_error").and_then(Value::as_str);
        let said = if text.trim().is_empty() {
            api_error.unwrap_or("it reported an error").to_owned()
        } else {
            text.trim().to_owned()
        };
        let signed_out = matches!(api_error, Some("no_credential" | "authentication_failed"))
            || text.starts_with("Not logged in");
        return Err(if signed_out {
            DraftError::NotLoggedIn(said)
        } else {
            DraftError::Failed(said)
        });
    }
    parse_message(text)
}

/// A reply split into subject and body, after taking off what the model
/// was told not to write but may: a code fence around it and trailers
/// (`Co-Authored-By:`, `Signed-off-by:`, a "Generated with" line).
pub(crate) fn parse_message(reply: &str) -> Result<CommitMessage, DraftError> {
    let mut lines: Vec<&str> = reply.trim().lines().map(str::trim_end).collect();
    if lines.first().is_some_and(|line| line.starts_with("```")) {
        lines.remove(0);
        if lines.last().is_some_and(|line| line.trim() == "```") {
            lines.pop();
        }
    }
    lines.retain(|line| !is_trailer(line));
    let mut lines = lines.into_iter().skip_while(|line| line.trim().is_empty());
    let subject = lines.next().map(str::trim).unwrap_or_default();
    if subject.is_empty() {
        return Err(DraftError::Empty);
    }
    let body: Vec<&str> = lines.collect();
    let body = body.join("\n").trim().to_owned();
    Ok(CommitMessage {
        subject: subject.to_owned(),
        body,
    })
}

/// Whether `line` is a trailer the message must not have.
fn is_trailer(line: &str) -> bool {
    let lower = line.trim().to_ascii_lowercase();
    lower.starts_with("co-authored-by:")
        || lower.starts_with("signed-off-by:")
        || (lower.contains("generated with") && lower.contains("claude"))
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};

    use super::*;

    /// What `claude -p --output-format json` 2.1.352 printed for a reply
    /// of "ok", cut to the fields this module reads and a few beside them.
    const ANSWERED: &str = r#"{"duration_api_ms":1232,"stop_reason":"end_turn","session_id":"5b9fa7f7-b95f-409d-a0ad-7534d0d6f848","total_cost_usd":0.0002573,"permission_denials":[],"terminal_reason":"completed","is_error":false,"num_turns":1,"subtype":"success","api_error_status":null,"result":"ok","type":"result"}"#;

    /// What it printed with no login (an empty `CLAUDE_CONFIG_DIR`), cut
    /// the same way.
    const NOT_LOGGED_IN: &str = r#"{"duration_api_ms":0,"stop_reason":"stop_sequence","session_id":"3830f37e-a11a-4c82-bf4b-90c2fb44e4f9","total_cost_usd":0,"terminal_reason":"api_error","is_error":true,"num_turns":1,"subtype":"success","api_error_status":null,"api_error":"no_credential","result":"Not logged in · Please run /login","type":"result"}"#;

    fn answered(reply: &str) -> String {
        let mut value: Value = serde_json::from_str(ANSWERED).unwrap();
        value["result"] = Value::from(reply);
        value.to_string()
    }

    fn message(subject: &str, body: &str) -> CommitMessage {
        CommitMessage {
            subject: subject.to_owned(),
            body: body.to_owned(),
        }
    }

    #[test]
    fn the_flags_ask_for_the_small_model_without_tools_or_a_saved_session() {
        let args: Vec<String> = command_args()
            .into_iter()
            .map(|arg| arg.into_string().unwrap())
            .collect();
        let after = |flag: &str| {
            let at = args.iter().position(|arg| arg == flag).unwrap();
            args[at + 1].clone()
        };
        assert_eq!(args[0], "-p");
        assert_eq!(after("--model"), DRAFT_MODEL);
        assert_eq!(DRAFT_MODEL, "haiku", "the alias follows new Haiku releases");
        assert_eq!(after("--output-format"), "json");
        assert_eq!(after("--tools"), "", "no tools at all");
        assert_eq!(after("--system-prompt"), INSTRUCTIONS);
        for flag in [
            "--no-session-persistence",
            "--strict-mcp-config",
            "--disable-slash-commands",
        ] {
            assert!(args.iter().any(|arg| arg == flag), "{flag}");
        }
    }

    #[test]
    fn the_instructions_ask_for_the_conventional_shape_and_no_attribution() {
        for asked in [
            "72",
            "imperative",
            "blank line",
            "why",
            "plain text",
            "Co-Authored-By",
            "AI",
            "recent commit subjects",
        ] {
            assert!(INSTRUCTIONS.contains(asked), "{asked}");
        }
    }

    #[test]
    fn the_prompt_lists_every_file_then_the_diff() {
        let prompt = prompt(&ChangesToDescribe {
            stat: " src/a.rs | 2 +-\n 1 file changed\n".into(),
            diff: "diff --git a/src/a.rs b/src/a.rs\n-old\n+new\n".into(),
            truncated: false,
            untracked: vec!["notes.md".into()],
            recent_subjects: Vec::new(),
        });
        assert_eq!(
            prompt,
            "Write the commit message for these changes.\n\
             \nChanged files:\n src/a.rs | 2 +-\n 1 file changed\n\
             \nNew files:\nnotes.md\n\
             \nDiff:\ndiff --git a/src/a.rs b/src/a.rs\n-old\n+new\n"
        );
    }

    /// The repository's latest subjects come first, so the model can
    /// match its style (prefixes, capitals) before reading the changes.
    #[test]
    fn the_prompt_starts_with_the_repositorys_recent_subjects() {
        let prompt = prompt(&ChangesToDescribe {
            stat: " a.rs | 1 +\n".into(),
            diff: String::new(),
            truncated: false,
            untracked: Vec::new(),
            recent_subjects: vec!["feat(ui): show status".into(), "fix: retry".into()],
        });
        assert_eq!(
            prompt,
            "Write the commit message for these changes.\n\
             \nRecent commit subjects in this repository, newest first:\n\
             feat(ui): show status\nfix: retry\n\
             \nChanged files:\n a.rs | 1 +\n"
        );
    }

    #[test]
    fn a_pull_request_prompt_gives_the_base_the_commits_then_the_changes() {
        let prompt = pull_request_prompt(&BranchToDescribe {
            base: "main".into(),
            commits: vec!["Add a limiter\n\nTen a minute.".into(), "Test it".into()],
            stat: " src/a.rs | 2 +-\n".into(),
            diff: "+new\n".into(),
            truncated: false,
            untracked: vec!["notes.md".into()],
        });
        assert_eq!(
            prompt,
            "Write the pull request for this branch, which would merge into main.\n\
             \nIts commits, oldest first:\n---\nAdd a limiter\n\nTen a minute.\n---\nTest it\n\
             \nChanged files:\n src/a.rs | 2 +-\n\
             \nNew files:\nnotes.md\n\
             \nDiff:\n+new\n"
        );
    }

    #[test]
    fn a_pull_request_is_asked_for_in_markdown_with_no_attribution() {
        for asked in [
            "72",
            "imperative",
            "## Summary",
            "Markdown",
            "AI",
            "Co-Authored-By",
        ] {
            assert!(PULL_REQUEST_INSTRUCTIONS.contains(asked), "{asked}");
        }
        let args: Vec<String> = command_args_with(PULL_REQUEST_INSTRUCTIONS)
            .into_iter()
            .map(|arg| arg.into_string().unwrap())
            .collect();
        assert_eq!(
            args.last().map(String::as_str),
            Some(PULL_REQUEST_INSTRUCTIONS)
        );
        assert!(args.iter().any(|arg| arg == DRAFT_MODEL));
    }

    #[test]
    fn a_cut_diff_says_so_and_a_long_list_of_new_files_is_counted() {
        let prompt = prompt(&ChangesToDescribe {
            stat: String::new(),
            diff: "+a\n".into(),
            truncated: true,
            untracked: (0..UNTRACKED_LISTED + 3).map(|i| format!("f{i}")).collect(),
            recent_subjects: Vec::new(),
        });
        assert!(prompt.contains("[The diff was cut to fit;"), "{prompt}");
        assert!(prompt.contains("f199\nand 3 more\n"), "{prompt}");
        assert!(!prompt.contains("f200"));
        assert!(!prompt.contains("Changed files:"), "no empty sections");
    }

    #[test]
    fn a_reply_is_split_into_subject_and_body() {
        assert_eq!(
            parse_message("Add a draft call\n\nThe commit button needs a message.\nIt is cheap.\n"),
            Ok(message(
                "Add a draft call",
                "The commit button needs a message.\nIt is cheap."
            ))
        );
        assert_eq!(
            parse_message("  Fix a typo  \n"),
            Ok(message("Fix a typo", ""))
        );
    }

    #[test]
    fn fences_and_trailers_the_model_was_told_not_to_write_are_taken_off() {
        let reply = "```\nAdd a thing\n\nBecause.\n\nCo-Authored-By: Claude <noreply@anthropic.com>\nSigned-off-by: X\n🤖 Generated with [Claude Code](https://claude.com/claude-code)\n```";
        assert_eq!(parse_message(reply), Ok(message("Add a thing", "Because.")));
    }

    #[test]
    fn an_empty_reply_is_an_error() {
        assert_eq!(parse_message("  \n\n"), Err(DraftError::Empty));
        assert_eq!(parse_message("```\n```"), Err(DraftError::Empty));
        assert_eq!(read_output(&answered(""), "", true), Err(DraftError::Empty));
    }

    #[test]
    fn the_result_of_the_json_output_is_the_message() {
        let stdout = format!("a warning line\n{}\n", answered("Add x\n\nWhy."));
        assert_eq!(read_output(&stdout, "", true), Ok(message("Add x", "Why.")));
        assert_eq!(read_output(ANSWERED, "", true), Ok(message("ok", "")));
    }

    #[test]
    fn no_login_is_told_apart_from_other_failures() {
        assert_eq!(
            read_output(NOT_LOGGED_IN, "", false),
            Err(DraftError::NotLoggedIn(
                "Not logged in · Please run /login".into()
            ))
        );
        let mut overloaded: Value = serde_json::from_str(NOT_LOGGED_IN).unwrap();
        overloaded["api_error"] = Value::from("overloaded");
        overloaded["result"] = Value::from("API Error: overloaded");
        assert_eq!(
            read_output(&overloaded.to_string(), "", false),
            Err(DraftError::Failed("API Error: overloaded".into()))
        );
    }

    #[test]
    fn output_with_no_result_fails_with_what_claude_said() {
        assert_eq!(
            read_output("", "error: unknown option '--tools'\n", false),
            Err(DraftError::Failed("error: unknown option '--tools'".into()))
        );
        assert!(matches!(
            read_output("not json", "", true),
            Err(DraftError::Failed(said)) if said == "not json"
        ));
    }

    /// Helper process: a `claude` that reads the prompt and answers with
    /// a message naming the first changed file. Runs only when a test
    /// starts this binary with `--ignored --exact`.
    #[test]
    #[ignore = "helper process for the draft tests"]
    fn helper_answers() {
        let mut input = String::new();
        std::io::stdin().read_to_string(&mut input).unwrap();
        let file = input
            .lines()
            .skip_while(|line| *line != "Changed files:")
            .nth(1)
            .unwrap_or("nothing")
            .trim()
            .to_owned();
        let reply = format!("Change {file}\n\nRead {} bytes.", input.len());
        let mut out = std::io::stdout().lock();
        writeln!(out, "{}", answered(&reply)).unwrap();
        out.flush().unwrap();
    }

    #[test]
    #[ignore = "helper process for the draft tests"]
    fn helper_is_signed_out() {
        let mut out = std::io::stdout().lock();
        writeln!(out, "{NOT_LOGGED_IN}").unwrap();
        out.flush().unwrap();
        std::process::exit(1);
    }

    #[test]
    #[ignore = "helper process for the draft tests"]
    fn helper_hangs() {
        std::thread::sleep(Duration::from_secs(60));
    }

    fn helper(name: &str) -> Spawn {
        let exe = std::env::current_exe().unwrap();
        Spawn::background(exe).args(["--ignored", "--exact", name])
    }

    #[tokio::test]
    async fn a_draft_reads_the_changes_on_stdin_and_answers_on_stdout() {
        let changes = ChangesToDescribe {
            stat: " src/lib.rs | 1 +\n".into(),
            // Larger than a pipe's buffer, so stdin must be written while
            // the process runs.
            diff: "+x\n".repeat(100_000),
            truncated: false,
            untracked: Vec::new(),
            recent_subjects: Vec::new(),
        };
        let input = prompt(&changes);
        let length = input.len();
        let drafted = run_draft(
            helper("draft::tests::helper_answers"),
            input,
            Duration::from_secs(30),
        )
        .await;
        assert_eq!(
            drafted,
            Ok(message(
                "Change src/lib.rs | 1 +",
                &format!("Read {length} bytes.")
            ))
        );
    }

    #[tokio::test]
    async fn a_signed_out_claude_says_so() {
        let drafted = run_draft(
            helper("draft::tests::helper_is_signed_out"),
            "x".into(),
            Duration::from_secs(30),
        )
        .await;
        assert!(
            matches!(drafted, Err(DraftError::NotLoggedIn(_))),
            "{drafted:?}"
        );
    }

    #[tokio::test]
    async fn a_hung_draft_is_killed() {
        let started = std::time::Instant::now();
        let drafted = run_draft(
            helper("draft::tests::helper_hangs"),
            "x".into(),
            Duration::from_millis(500),
        )
        .await;
        assert_eq!(
            drafted,
            Err(DraftError::TimedOut {
                after: Duration::from_millis(500)
            })
        );
        assert!(started.elapsed() < Duration::from_secs(20));
    }

    #[tokio::test]
    async fn a_missing_claude_is_not_found() {
        let missing = tempfile::tempdir().unwrap().path().join("claude.exe");
        let drafter = UsersClaudeDrafter::new(crate::fixed_config(crate::ClaudeConfig {
            path: Some(missing),
            ..Default::default()
        }));
        let drafted = drafter
            .draft(std::env::temp_dir(), ChangesToDescribe::default())
            .await;
        assert_eq!(drafted, Err(DraftError::NotFound(FindError::NotInstalled)));
    }
}
