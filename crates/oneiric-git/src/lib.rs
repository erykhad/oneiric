//! Git, through the user's own `git` binary (ADR 0014): making a thread's
//! worktree and copying into it the untracked files its repository's
//! `.worktreeinclude` names, removing it and its branch again, reading a
//! folder's status (ADR 0015) and its commit history (ADR 0019),
//! and reading what a commit of a working
//! folder would hold, to describe it (ADR 0016); and what the git button
//! runs: staging, committing what is staged, pushing, pulling, fetching
//! and undoing the last commit (ADR 0017); where a folder's branch is
//! pushed, for its pull request (ADR 0020); and what a worktree starts
//! from: `origin`'s default branch after a fetch, an existing branch or a
//! pull request's head (ADR 0022); and the fetches nobody asked for, which
//! ask nobody anything (ADR 0031).
//!
//! The CLI, not a library: it is what the user's other tools run, it reads
//! their configuration and hooks, and it refuses to clobber uncommitted
//! work where libgit2 has not (Vibe Kanban moved its writes to the CLI for
//! that and for repositories shared between WSL and Windows). Every call
//! blocks until git exits; run it off the async runtime.

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use oneiric_process::{Finished, ResolveError, Spawn};

mod actions;
mod background;
mod commits;
mod push_target;
mod snapshots;
mod start;
mod status;

pub use actions::{Commit, Pushed};
pub use background::BackgroundFetch;
pub use commits::{Author, BranchCommit, BranchCommits, MAX_HISTORY};
pub use push_target::{PushTarget, WorktreeTargets};
pub use snapshots::{FileChanges, MAX_BRANCHES, MAX_COMMITS, Sources, TurnPoint, turn_ref};
pub use start::{BranchRef, Checkout, ORIGIN, TipCommit};
pub use status::{
    ChangeKind, ChangedFile, LineCounts, MAX_FILES, RepoStatus, Staging, Status, Upstream,
};

/// The file at a repository's root that names, in `.gitignore` syntax, the
/// untracked files (such as `.env`) a new worktree gets a copy of: the
/// convention Orca, Conductor, Codex and Claude Code share.
pub const WORKTREE_INCLUDE: &str = ".worktreeinclude";

/// Why a git operation failed.
#[derive(Debug, thiserror::Error)]
pub enum GitError {
    #[error("git was not found: {0}")]
    NotFound(#[from] ResolveError),
    #[error("could not run git: {0}")]
    Spawn(#[source] io::Error),
    /// Git ran and refused: what it printed on stderr (or stdout, if that
    /// was all it said).
    #[error("{0}")]
    Failed(String),
    #[error("could not copy {path}: {source}")]
    Copy {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
}

/// The user's `git`.
#[derive(Debug, Clone)]
pub struct Git {
    program: PathBuf,
}

/// Whether git lists a folder among a repository's worktrees
/// ([`Git::listed`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Listed {
    No,
    Worktree,
    /// Locked, as git keeps one from before its checkout until it is done:
    /// one nobody else locked was cut off halfway.
    Locked,
}

impl Git {
    /// The `git` on `PATH`.
    pub fn find() -> Result<Self, GitError> {
        Ok(Self::at(oneiric_process::resolve_program("git")?))
    }

    /// The git at `program`, an absolute path.
    pub fn at(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
        }
    }

    /// Where this git is: an absolute path.
    pub fn program(&self) -> &Path {
        &self.program
    }

    /// Its version, as `git --version` says it after "git version"
    /// (`2.47.1.windows.1`), for the settings window.
    pub fn version(&self) -> Result<String, GitError> {
        let stdout = self.run(&std::env::temp_dir(), ["--version"])?;
        let said = String::from_utf8_lossy(&stdout);
        parse_version(&said)
            .ok_or_else(|| GitError::Failed(format!("unexpected git --version: {}", said.trim())))
    }

    /// Run git in `dir` with `args`, and return what it printed on stdout.
    fn run<I, A>(&self, dir: &Path, args: I) -> Result<Vec<u8>, GitError>
    where
        I: IntoIterator<Item = A>,
        A: AsRef<OsStr>,
    {
        self.run_env(dir, args, &[])
    }

    /// [`Git::run`], with `env` set for git too (a scratch index).
    fn run_env<I, A>(
        &self,
        dir: &Path,
        args: I,
        env: &[(&str, &OsStr)],
    ) -> Result<Vec<u8>, GitError>
    where
        I: IntoIterator<Item = A>,
        A: AsRef<OsStr>,
    {
        self.run_with(dir, args, env, None, &[0])
    }

    /// Run git in `dir` with `args`, `env` set and `input` on its stdin,
    /// taking any exit code in `ok` as success (`git add --ignore-errors`
    /// exits 1 when it skipped a file, 128 when it failed).
    fn run_with<I, A>(
        &self,
        dir: &Path,
        args: I,
        env: &[(&str, &OsStr)],
        input: Option<&[u8]>,
        ok: &[i32],
    ) -> Result<Vec<u8>, GitError>
    where
        I: IntoIterator<Item = A>,
        A: AsRef<OsStr>,
    {
        let mut spawn = self.spawn(dir, args, env);
        if let Some(input) = input {
            spawn = spawn.input(input.to_vec());
        }
        printed(spawn.run(), ok)
    }

    /// [`Git::run_env`], for at most `limit`.
    fn run_within<I, A>(
        &self,
        dir: &Path,
        args: I,
        env: &[(&str, &OsStr)],
        limit: Duration,
    ) -> Result<Vec<u8>, GitError>
    where
        I: IntoIterator<Item = A>,
        A: AsRef<OsStr>,
    {
        printed(self.spawn(dir, args, env).run_within(limit), &[0])
    }

    /// Git, to run in `dir` with `args` and `env` set.
    fn spawn<I, A>(&self, dir: &Path, args: I, env: &[(&str, &OsStr)]) -> Spawn
    where
        I: IntoIterator<Item = A>,
        A: AsRef<OsStr>,
    {
        let spawn = Spawn::background(&self.program)
            .current_dir(dir)
            .args(args.into_iter().map(|arg| arg.as_ref().to_owned()))
            // Never wait for a password or an editor nobody can see.
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_EDITOR", "true");
        env.iter()
            .fold(spawn, |spawn, (key, value)| spawn.env(*key, *value))
    }

    /// Whether the repository at `repo` has a local branch `branch`.
    pub fn has_branch(&self, repo: &Path, branch: &str) -> Result<bool, GitError> {
        let listed = self.run(
            repo,
            [
                OsStr::new("branch"),
                OsStr::new("--list"),
                OsStr::new("--"),
                OsStr::new(branch),
            ],
        )?;
        Ok(!listed.iter().all(u8::is_ascii_whitespace))
    }

    /// Whether `path` (which must exist) is one of the repository at
    /// `repo`'s worktrees, as git lists them.
    pub fn listed(&self, repo: &Path, path: &Path) -> Result<Listed, GitError> {
        let Ok(path) = fs::canonicalize(path) else {
            return Ok(Listed::No);
        };
        let out = self.run(repo, ["worktree", "list", "--porcelain"])?;
        // One block of lines per worktree, its path first.
        let mut listed = Listed::No;
        for line in out.split(|byte| *byte == b'\n') {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            if let Some(at) = line.strip_prefix(b"worktree ") {
                if listed != Listed::No {
                    break;
                }
                let at = fs::canonicalize(String::from_utf8_lossy(at).as_ref());
                if at.is_ok_and(|at| at == path) {
                    listed = Listed::Worktree;
                }
            } else if listed != Listed::No && line.starts_with(b"locked") {
                listed = Listed::Locked;
            }
        }
        Ok(listed)
    }

    /// Remove the worktree of the repository at `repo` that is at `path`,
    /// uncommitted changes and untracked files included, locked or not (git
    /// keeps one locked while it makes it), then prune git's list of
    /// worktrees. A folder already gone is no error: it is only
    /// pruned from the list.
    pub fn remove_worktree(&self, repo: &Path, path: &Path) -> Result<(), GitError> {
        if path.exists() {
            self.run(
                repo,
                [
                    OsStr::new("worktree"),
                    OsStr::new("remove"),
                    // Twice, for a locked one.
                    OsStr::new("--force"),
                    OsStr::new("--force"),
                    path.as_os_str(),
                ],
            )?;
        }
        self.run(repo, ["worktree", "prune"])?;
        Ok(())
    }

    /// Delete the branch `branch` of the repository at `repo`, merged or
    /// not. One that does not exist is no error; one checked out in a
    /// worktree is refused by git.
    pub fn delete_branch(&self, repo: &Path, branch: &str) -> Result<(), GitError> {
        if !self.has_branch(repo, branch)? {
            return Ok(());
        }
        self.run(
            repo,
            [
                OsStr::new("branch"),
                OsStr::new("-D"),
                OsStr::new("--"),
                OsStr::new(branch),
            ],
        )?;
        Ok(())
    }

    /// Whether the repository `dir` is in tracks `path`, or anything in it.
    pub fn tracks(&self, dir: &Path, path: &Path) -> Result<bool, GitError> {
        let listed = self.run(
            dir,
            [
                OsStr::new("--literal-pathspecs"),
                OsStr::new("ls-files"),
                OsStr::new("-z"),
                OsStr::new("--"),
                path.as_os_str(),
            ],
        )?;
        Ok(!listed.is_empty())
    }

    /// Copy into `worktree` each untracked file or folder of `repo` that
    /// `repo`'s [`WORKTREE_INCLUDE`] names, at the same relative path, and
    /// return those paths. Tracked files are in the worktree already. With
    /// no such file there is nothing to copy.
    pub fn copy_included(&self, repo: &Path, worktree: &Path) -> Result<Vec<PathBuf>, GitError> {
        let include = repo.join(WORKTREE_INCLUDE);
        if !include.is_file() {
            return Ok(Vec::new());
        }
        // Untracked entries matching the patterns; a folder that matches
        // as a whole is listed once, as `folder/`.
        let listed = self.run(
            repo,
            [
                OsStr::new("ls-files"),
                OsStr::new("-z"),
                OsStr::new("--others"),
                OsStr::new("--ignored"),
                OsStr::new("--directory"),
                OsStr::new("--exclude-from"),
                include.as_os_str(),
            ],
        )?;
        let mut copied = Vec::new();
        for entry in listed
            .split(|byte| *byte == 0)
            .filter(|entry| !entry.is_empty())
        {
            let relative = String::from_utf8_lossy(entry);
            let relative = PathBuf::from(relative.trim_end_matches('/'));
            copy_tree(&repo.join(&relative), &worktree.join(&relative))?;
            copied.push(relative);
        }
        Ok(copied)
    }

    /// What a commit of everything in `dir`'s working folder would hold,
    /// to describe it in a commit message: staged and unstaged changes to
    /// tracked files against `HEAD` (against nothing in a repository with
    /// no commit yet), and the names of untracked files that are not
    /// ignored, with the latest commit subjects. The diff is cut after the
    /// last whole line that fits in `limit` bytes; the summary of changed
    /// files is always whole.
    pub fn changes_to_describe(&self, dir: &Path, limit: usize) -> Result<Changes, GitError> {
        // Readable paths, no colour, no external diff or text conversion
        // the user configured for their terminal.
        let diff = |extra: &[&str]| {
            let mut args = vec![
                "-c",
                "core.quotePath=false",
                "diff",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
            ];
            args.extend_from_slice(extra);
            self.run(dir, args)
                .map(|out| String::from_utf8_lossy(&out).into_owned())
        };
        // Outside a repository, git's own words for it (`diff` would
        // compare files outside git instead).
        self.run(dir, ["rev-parse", "--git-dir"])?;
        let has_head = self
            .run(dir, ["rev-parse", "--verify", "--quiet", "HEAD"])
            .is_ok();
        let (stat, full) = if has_head {
            (diff(&["--stat=200", "HEAD"])?, diff(&["HEAD"])?)
        } else {
            // Nothing to compare with: what is staged, then what changed
            // in those files since.
            (
                diff(&["--stat=200", "--cached"])? + &diff(&["--stat=200"])?,
                diff(&["--cached"])? + &diff(&[])?,
            )
        };
        let listed = self.run(
            dir,
            [
                "-c",
                "core.quotePath=false",
                "ls-files",
                "-z",
                "--others",
                "--exclude-standard",
            ],
        )?;
        let untracked = listed
            .split(|byte| *byte == 0)
            .filter(|entry| !entry.is_empty())
            .map(|entry| String::from_utf8_lossy(entry).into_owned())
            .collect();
        let recent_subjects = if has_head {
            let log = self.run(dir, ["log", "-n", RECENT_SUBJECTS, "--format=%s"])?;
            String::from_utf8_lossy(&log)
                .lines()
                .map(str::to_owned)
                .collect()
        } else {
            Vec::new()
        };
        let (diff, truncated) = cut_at_line(full, limit);
        Ok(Changes {
            stat,
            diff,
            truncated,
            untracked,
            recent_subjects,
        })
    }
}

/// What git printed on stdout if it `ran` and exited with a code in `ok`,
/// else what it said is wrong.
fn printed(ran: io::Result<Finished>, ok: &[i32]) -> Result<Vec<u8>, GitError> {
    let finished = ran.map_err(GitError::Spawn)?;
    if finished.code.is_some_and(|code| ok.contains(&code)) {
        return Ok(finished.stdout);
    }
    let said = if finished.stderr.iter().all(u8::is_ascii_whitespace) {
        &finished.stdout
    } else {
        &finished.stderr
    };
    let message = String::from_utf8_lossy(said).trim().to_owned();
    Err(GitError::Failed(if message.is_empty() {
        format!("git exited with {:?}", finished.code)
    } else {
        message
    }))
}

/// How many of the latest commit subjects come with [`Changes`].
pub const RECENT_SUBJECTS: &str = "10";

/// What a commit of a working folder would hold ([`Git::changes_to_describe`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Changes {
    /// `git diff --stat`: every changed tracked file, never cut.
    pub stat: String,
    /// The changes to tracked files, as a unified diff, maybe cut.
    pub diff: String,
    /// Whether `diff` was cut to fit the limit.
    pub truncated: bool,
    /// Untracked files that are not ignored, relative to the repository's
    /// root, with `/` between folders.
    pub untracked: Vec<String>,
    /// The subjects of the latest commits on `HEAD`, newest first, at
    /// most [`RECENT_SUBJECTS`]: the repository's own style for a message.
    pub recent_subjects: Vec<String>,
}

impl Changes {
    /// Whether there is nothing to commit.
    pub fn is_empty(&self) -> bool {
        self.diff.trim().is_empty() && self.untracked.is_empty()
    }
}

/// `text` cut after its last whole line within `limit` bytes, and whether
/// anything was cut.
fn cut_at_line(mut text: String, limit: usize) -> (String, bool) {
    if text.len() <= limit {
        return (text, false);
    }
    // A newline is one byte, so the last one before `limit` ends a whole
    // line, and cutting after it is always at a character boundary.
    let end = text.as_bytes()[..limit]
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |newline| newline + 1);
    text.truncate(end);
    (text, true)
}

/// Copy the file or folder at `from` to `to`, making `to`'s parents.
fn copy_tree(from: &Path, to: &Path) -> Result<(), GitError> {
    let failed = |source| GitError::Copy {
        path: from.to_owned(),
        source,
    };
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent).map_err(failed)?;
    }
    if from.is_dir() {
        fs::create_dir_all(to).map_err(failed)?;
        for entry in fs::read_dir(from).map_err(failed)? {
            let entry = entry.map_err(failed)?;
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
    } else {
        fs::copy(from, to).map_err(failed)?;
    }
    Ok(())
}

/// The version in `git --version`'s first line (`git version 2.47.1`).
fn parse_version(stdout: &str) -> Option<String> {
    let version = stdout.lines().next()?.trim().strip_prefix("git version ")?;
    let version = version.trim();
    (!version.is_empty()).then(|| version.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A repository with one commit on `main`, in a temporary folder.
    fn repo() -> (tempfile::TempDir, Git) {
        let dir = tempfile::tempdir().unwrap();
        let git = Git::find().unwrap();
        let root = dir.path();
        git.run(root, ["init", "-q", "-b", "main"]).unwrap();
        git.run(root, ["config", "user.email", "test@example.com"])
            .unwrap();
        git.run(root, ["config", "user.name", "Test"]).unwrap();
        fs::write(root.join("README.md"), "hello").unwrap();
        fs::write(root.join(".gitignore"), ".env\nnode_modules/\n").unwrap();
        git.run(root, ["add", "."]).unwrap();
        git.run(root, ["commit", "-q", "-m", "first"]).unwrap();
        (dir, git)
    }

    /// Make the worktree on a new branch `branch` from the current commit
    /// and copy its files in, as the daemon does.
    fn add_worktree(git: &Git, repo: &Path, path: &Path, branch: &str) -> Result<(), GitError> {
        let checkout = Checkout::NewBranch {
            branch,
            from: "HEAD",
        };
        git.add_worktree(repo, path, checkout)?;
        git.copy_included(repo, path)?;
        Ok(())
    }

    fn branch_of(git: &Git, dir: &Path) -> String {
        let out = git.run(dir, ["rev-parse", "--abbrev-ref", "HEAD"]).unwrap();
        String::from_utf8(out).unwrap().trim().to_owned()
    }

    #[test]
    fn what_is_in_the_repository_is_told_from_what_only_lies_in_it() {
        let (repo, git) = repo();
        let root = repo.path();
        for venv in ["mine", "theirs"] {
            fs::create_dir(root.join(venv)).unwrap();
            fs::write(root.join(venv).join("pyvenv.cfg"), "").unwrap();
        }
        git.run(root, ["add", "theirs"]).unwrap();
        assert!(git.tracks(root, &root.join("theirs")).unwrap());
        assert!(!git.tracks(root, &root.join("mine")).unwrap());
        let elsewhere = tempfile::tempdir().unwrap();
        assert!(git.tracks(elsewhere.path(), elsewhere.path()).is_err());
    }

    #[test]
    fn the_version_is_what_git_version_says_after_its_name() {
        assert_eq!(
            parse_version("git version 2.47.1.windows.1\n").as_deref(),
            Some("2.47.1.windows.1")
        );
        assert_eq!(
            parse_version("git version 2.39.5 (Apple Git-154)\n").as_deref(),
            Some("2.39.5 (Apple Git-154)")
        );
        assert_eq!(parse_version("something else"), None);
        assert_eq!(parse_version(""), None);
    }

    #[test]
    fn the_users_git_says_its_version() {
        let git = Git::find().unwrap();
        let version = git.version().unwrap();
        assert!(
            version.starts_with(|c: char| c.is_ascii_digit()),
            "{version}"
        );
        assert!(git.program().is_absolute());
    }

    #[test]
    fn a_worktree_is_made_on_a_new_branch_outside_the_repository() {
        let (repo, git) = repo();
        let elsewhere = tempfile::tempdir().unwrap();
        let path = elsewhere.path().join("app").join("thread-2");
        add_worktree(&git, repo.path(), &path, "oneiric/thread-2").unwrap();
        assert_eq!(fs::read_to_string(path.join("README.md")).unwrap(), "hello");
        assert_eq!(branch_of(&git, &path), "oneiric/thread-2");
        assert_eq!(
            branch_of(&git, repo.path()),
            "main",
            "the checkout is untouched"
        );
    }

    #[test]
    fn the_untracked_files_worktreeinclude_names_are_copied_in() {
        let (repo, git) = repo();
        let root = repo.path();
        fs::write(root.join(".env"), "KEY=1\n").unwrap();
        fs::create_dir_all(root.join("node_modules").join("pkg")).unwrap();
        fs::write(root.join("node_modules").join("pkg").join("index.js"), "x").unwrap();
        fs::write(root.join("notes.txt"), "not listed").unwrap();
        fs::write(root.join(WORKTREE_INCLUDE), ".env\nnode_modules/\n").unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let path = elsewhere.path().join("wt");
        add_worktree(&git, root, &path, "oneiric/thread-3").unwrap();
        assert_eq!(fs::read_to_string(path.join(".env")).unwrap(), "KEY=1\n");
        assert_eq!(
            fs::read_to_string(path.join("node_modules").join("pkg").join("index.js")).unwrap(),
            "x"
        );
        assert!(!path.join("notes.txt").exists(), "only what it names");
    }

    #[test]
    fn with_no_worktreeinclude_nothing_is_copied() {
        let (repo, git) = repo();
        fs::write(repo.path().join(".env"), "KEY=1\n").unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let path = elsewhere.path().join("wt");
        add_worktree(&git, repo.path(), &path, "b").unwrap();
        assert!(!path.join(".env").exists());
    }

    #[test]
    fn a_folder_that_is_not_a_repository_fails_with_what_git_said() {
        let plain = tempfile::tempdir().unwrap();
        let git = Git::find().unwrap();
        let err = add_worktree(&git, plain.path(), &plain.path().join("wt"), "b").unwrap_err();
        assert!(
            matches!(&err, GitError::Failed(message) if message.contains("not a git repository")),
            "{err}"
        );
    }

    #[test]
    fn staged_and_unstaged_changes_and_new_files_are_described() {
        let (repo, git) = repo();
        let root = repo.path();
        fs::write(root.join("README.md"), "hello\nworld\n").unwrap();
        fs::write(root.join("staged.txt"), "staged\n").unwrap();
        git.run(root, ["add", "staged.txt"]).unwrap();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src").join("new.rs"), "fn main() {}\n").unwrap();
        fs::write(root.join(".env"), "ignored\n").unwrap();

        let changes = git.changes_to_describe(root, 100_000).unwrap();
        assert!(changes.stat.contains("README.md"), "{}", changes.stat);
        assert!(changes.stat.contains("staged.txt"), "{}", changes.stat);
        assert!(changes.diff.contains("+world"), "{}", changes.diff);
        assert!(changes.diff.contains("+staged"), "{}", changes.diff);
        assert_eq!(changes.untracked, ["src/new.rs"], "ignored files left out");
        assert!(!changes.truncated);
        assert!(!changes.is_empty());
    }

    /// The repository's own style is shown to whoever writes the message:
    /// its latest commit subjects, newest first.
    #[test]
    fn the_latest_commit_subjects_come_with_the_changes() {
        let (repo, git) = repo();
        let root = repo.path();
        for subject in ["fix(ui): second", "feat: third"] {
            git.run(root, ["commit", "-q", "--allow-empty", "-m", subject])
                .unwrap();
        }
        fs::write(root.join("README.md"), "changed\n").unwrap();

        let changes = git.changes_to_describe(root, 100_000).unwrap();
        assert_eq!(
            changes.recent_subjects,
            ["feat: third", "fix(ui): second", "first"]
        );
    }

    #[test]
    fn a_long_diff_is_cut_at_a_line_and_the_summary_kept_whole() {
        let (repo, git) = repo();
        let root = repo.path();
        let long: String = (0..2_000).map(|i| format!("line {i}\n")).collect();
        fs::write(root.join("README.md"), &long).unwrap();
        fs::write(root.join("other.txt"), "x\n").unwrap();
        git.run(root, ["add", "other.txt"]).unwrap();

        let changes = git.changes_to_describe(root, 1_000).unwrap();
        assert!(changes.truncated);
        assert!(changes.diff.len() <= 1_000, "{}", changes.diff.len());
        assert!(changes.diff.ends_with('\n'), "cut after a whole line");
        assert!(changes.stat.contains("README.md"));
        assert!(changes.stat.contains("other.txt"), "the stat is never cut");
    }

    #[test]
    fn a_clean_checkout_has_nothing_to_describe() {
        let (repo, git) = repo();
        let changes = git.changes_to_describe(repo.path(), 100_000).unwrap();
        assert!(changes.is_empty(), "{changes:?}");
    }

    #[test]
    fn a_repository_with_no_commit_yet_describes_what_is_staged() {
        let dir = tempfile::tempdir().unwrap();
        let git = Git::find().unwrap();
        let root = dir.path();
        git.run(root, ["init", "-q", "-b", "main"]).unwrap();
        fs::write(root.join("first.txt"), "first\n").unwrap();
        git.run(root, ["add", "first.txt"]).unwrap();
        fs::write(root.join("loose.txt"), "loose\n").unwrap();

        let changes = git.changes_to_describe(root, 100_000).unwrap();
        assert!(changes.diff.contains("+first"), "{}", changes.diff);
        assert!(changes.stat.contains("first.txt"), "{}", changes.stat);
        assert_eq!(changes.untracked, ["loose.txt"]);
        assert!(changes.recent_subjects.is_empty(), "no commit, no subjects");
    }

    #[test]
    fn changes_outside_a_repository_fail_with_what_git_said() {
        let plain = tempfile::tempdir().unwrap();
        let git = Git::find().unwrap();
        let err = git.changes_to_describe(plain.path(), 1_000).unwrap_err();
        assert!(
            matches!(&err, GitError::Failed(message) if message.contains("not a git repository")),
            "{err}"
        );
    }

    /// A retry after git made the branch but not the worktree takes that
    /// branch up; the worktree it makes is then listed.
    #[test]
    fn a_worktree_is_made_on_its_branch_if_that_exists_already() {
        let (repo, git) = repo();
        git.run(repo.path(), ["branch", "oneiric/thread-6"])
            .unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let path = elsewhere.path().join("wt");
        assert_eq!(git.listed(repo.path(), &path).unwrap(), Listed::No);
        let checkout = Checkout::Existing {
            branch: "oneiric/thread-6",
        };
        git.add_worktree(repo.path(), &path, checkout).unwrap();
        assert_eq!(branch_of(&git, &path), "oneiric/thread-6");
        assert_eq!(git.listed(repo.path(), &path).unwrap(), Listed::Worktree);
        assert_eq!(
            git.listed(repo.path(), elsewhere.path()).unwrap(),
            Listed::No
        );
        git.run(repo.path(), ["worktree", "lock", path.to_str().unwrap()])
            .unwrap();
        assert_eq!(git.listed(repo.path(), &path).unwrap(), Listed::Locked);
        git.remove_worktree(repo.path(), &path).unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn a_branch_that_exists_is_refused() {
        let (repo, git) = repo();
        let elsewhere = tempfile::tempdir().unwrap();
        let err =
            add_worktree(&git, repo.path(), &elsewhere.path().join("wt"), "main").unwrap_err();
        assert!(matches!(err, GitError::Failed(_)), "{err}");
    }

    fn branches(git: &Git, repo: &Path) -> String {
        let out = git
            .run(repo, ["branch", "--list", "--format=%(refname:short)"])
            .unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn a_worktree_with_uncommitted_changes_is_removed_and_its_branch_deleted() {
        let (repo, git) = repo();
        let elsewhere = tempfile::tempdir().unwrap();
        let path = elsewhere.path().join("app").join("thread-4");
        add_worktree(&git, repo.path(), &path, "oneiric/thread-4").unwrap();
        fs::write(path.join("README.md"), "changed").unwrap();
        fs::write(path.join("new.txt"), "untracked").unwrap();
        git.remove_worktree(repo.path(), &path).unwrap();
        assert!(!path.exists());
        git.delete_branch(repo.path(), "oneiric/thread-4").unwrap();
        assert!(!branches(&git, repo.path()).contains("oneiric/thread-4"));
        let listed = git.run(repo.path(), ["worktree", "list"]).unwrap();
        assert!(
            !String::from_utf8(listed).unwrap().contains("thread-4"),
            "git forgot it"
        );
    }

    /// A folder already gone (removed by hand, or never made) is pruned
    /// from git's list, and a branch already gone is no error: removing
    /// again changes nothing.
    #[test]
    fn removing_what_is_already_gone_succeeds() {
        let (repo, git) = repo();
        let elsewhere = tempfile::tempdir().unwrap();
        let path = elsewhere.path().join("thread-5");
        add_worktree(&git, repo.path(), &path, "oneiric/thread-5").unwrap();
        fs::remove_dir_all(&path).unwrap();
        git.remove_worktree(repo.path(), &path).unwrap();
        let listed = git.run(repo.path(), ["worktree", "list"]).unwrap();
        // Not a short name: the repository's folder is listed too, and what
        // it is called is random.
        let listed = String::from_utf8(listed).unwrap();
        assert!(!listed.contains("thread-5"), "{listed}");
        git.delete_branch(repo.path(), "oneiric/thread-5").unwrap();
        git.remove_worktree(repo.path(), &path).unwrap();
        git.delete_branch(repo.path(), "oneiric/thread-5").unwrap();
    }

    #[test]
    fn a_branch_checked_out_elsewhere_is_not_deleted() {
        let (repo, git) = repo();
        let err = git.delete_branch(repo.path(), "main").unwrap_err();
        assert!(matches!(err, GitError::Failed(_)), "{err}");
        assert!(branches(&git, repo.path()).contains("main"));
    }
}
