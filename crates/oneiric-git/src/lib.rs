//! Git, through the user's own `git` binary (ADR 0014): making a thread's
//! worktree and copying into it the untracked files its repository's
//! `.worktreeinclude` names, removing it and its branch again, and reading
//! a folder's status (ADR 0015).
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

use oneiric_process::{ResolveError, Spawn};

mod status;

pub use status::{ChangeKind, ChangedFile, LineCounts, MAX_FILES, RepoStatus, Status, Upstream};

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

    /// Run git in `dir` with `args`, and return what it printed on stdout.
    fn run<I, A>(&self, dir: &Path, args: I) -> Result<Vec<u8>, GitError>
    where
        I: IntoIterator<Item = A>,
        A: AsRef<OsStr>,
    {
        let finished = Spawn::background(&self.program)
            .current_dir(dir)
            .args(args.into_iter().map(|arg| arg.as_ref().to_owned()))
            // Never wait for a password or an editor nobody can see.
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_EDITOR", "true")
            .run()
            .map_err(GitError::Spawn)?;
        if finished.success() {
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

    /// Make a worktree of the repository at `repo` at `path`, on a new
    /// branch `branch` from the repository's current commit, then copy in
    /// the files [`WORKTREE_INCLUDE`] names ([`Git::copy_included`]).
    /// `path`'s parent folders are made as needed; `path` itself must not
    /// exist, and `branch` must be new, or git refuses.
    pub fn add_worktree(&self, repo: &Path, path: &Path, branch: &str) -> Result<(), GitError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|source| GitError::Copy {
                path: parent.to_owned(),
                source,
            })?;
        }
        self.run(
            repo,
            [
                OsStr::new("worktree"),
                OsStr::new("add"),
                OsStr::new("-b"),
                OsStr::new(branch),
                path.as_os_str(),
                OsStr::new("HEAD"),
            ],
        )?;
        self.copy_included(repo, path)?;
        Ok(())
    }

    /// Remove the worktree of the repository at `repo` that is at `path`,
    /// uncommitted changes and untracked files included, then prune git's
    /// list of worktrees. A folder already gone is no error: it is only
    /// pruned from the list.
    pub fn remove_worktree(&self, repo: &Path, path: &Path) -> Result<(), GitError> {
        if path.exists() {
            self.run(
                repo,
                [
                    OsStr::new("worktree"),
                    OsStr::new("remove"),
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
        let listed = self.run(
            repo,
            [
                OsStr::new("branch"),
                OsStr::new("--list"),
                OsStr::new("--"),
                OsStr::new(branch),
            ],
        )?;
        if listed.iter().all(u8::is_ascii_whitespace) {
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

    fn branch_of(git: &Git, dir: &Path) -> String {
        let out = git.run(dir, ["rev-parse", "--abbrev-ref", "HEAD"]).unwrap();
        String::from_utf8(out).unwrap().trim().to_owned()
    }

    #[test]
    fn a_worktree_is_made_on_a_new_branch_outside_the_repository() {
        let (repo, git) = repo();
        let elsewhere = tempfile::tempdir().unwrap();
        let path = elsewhere.path().join("app").join("thread-2");
        git.add_worktree(repo.path(), &path, "oneiric/thread-2")
            .unwrap();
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
        git.add_worktree(root, &path, "oneiric/thread-3").unwrap();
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
        git.add_worktree(repo.path(), &path, "b").unwrap();
        assert!(!path.join(".env").exists());
    }

    #[test]
    fn a_folder_that_is_not_a_repository_fails_with_what_git_said() {
        let plain = tempfile::tempdir().unwrap();
        let git = Git::find().unwrap();
        let err = git
            .add_worktree(plain.path(), &plain.path().join("wt"), "b")
            .unwrap_err();
        assert!(
            matches!(&err, GitError::Failed(message) if message.contains("not a git repository")),
            "{err}"
        );
    }

    #[test]
    fn a_branch_that_exists_is_refused() {
        let (repo, git) = repo();
        let elsewhere = tempfile::tempdir().unwrap();
        let err = git
            .add_worktree(repo.path(), &elsewhere.path().join("wt"), "main")
            .unwrap_err();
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
        git.add_worktree(repo.path(), &path, "oneiric/thread-4")
            .unwrap();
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
        let path = elsewhere.path().join("wt");
        git.add_worktree(repo.path(), &path, "oneiric/thread-5")
            .unwrap();
        fs::remove_dir_all(&path).unwrap();
        git.remove_worktree(repo.path(), &path).unwrap();
        let listed = git.run(repo.path(), ["worktree", "list"]).unwrap();
        assert!(!String::from_utf8(listed).unwrap().contains("wt"));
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
