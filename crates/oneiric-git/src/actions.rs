//! What the git button runs (ADR 0017): moving the changes to a new
//! branch, staging and unstaging files, committing what is staged (or
//! every tracked change), pushing, pulling, fetching and undoing the last
//! commit.
//! Each refuses with git's own words, as [`Git::run`] reports them.

use std::path::Path;

use crate::{Git, GitError};

/// A commit that was made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    /// Its abbreviated hash.
    pub sha: String,
    /// Its first line.
    pub subject: String,
    /// Whether it has a parent commit (it is not the first).
    pub has_parent: bool,
}

/// Where a branch was pushed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pushed {
    pub remote: String,
    pub branch: String,
}

impl Git {
    /// Move the working changes onto a new branch `branch` made from the
    /// current commit (`git switch -c`), which becomes the checked-out one.
    pub fn create_branch(&self, dir: &Path, branch: &str) -> Result<(), GitError> {
        self.run(dir, ["switch", "-c", branch]).map(drop)
    }

    /// Commit what is staged in `dir`'s repository with `message`, or,
    /// with nothing staged, every change to a tracked file (Zed's "Commit
    /// Tracked": `git add -u`, new files left out). The user's hooks run
    /// as for any commit. Nothing to commit is an error.
    pub fn commit(&self, dir: &Path, message: &str) -> Result<Commit, GitError> {
        if !self.has_staged(dir) {
            self.run(dir, ["add", "-u", "--", ":/"])?;
        }
        if !self.has_staged(dir) {
            return Err(GitError::Failed("There is nothing to commit.".into()));
        }
        self.run(dir, ["commit", "--quiet", "--cleanup=strip", "-m", message])?;
        self.head_commit(dir)
    }

    /// Whether anything is staged (`--quiet` exits 1 when something is).
    fn has_staged(&self, dir: &Path) -> bool {
        self.run(dir, ["diff", "--cached", "--quiet"]).is_err()
    }

    /// Stage `paths` (relative to the repository's root, as the status
    /// names them): their whole change, a deletion or a new file too.
    pub fn stage(&self, dir: &Path, paths: &[String]) -> Result<(), GitError> {
        for batch in paths.chunks(PATHS_PER_RUN) {
            let mut args = vec!["add".to_owned(), "-A".to_owned(), "--".to_owned()];
            args.extend(batch.iter().map(|path| top_level(path)));
            self.run(dir, args)?;
        }
        Ok(())
    }

    /// Take `paths` out of the index, leaving their change in the working
    /// tree (`git restore --staged`; before the first commit, `git rm
    /// --cached`).
    pub fn unstage(&self, dir: &Path, paths: &[String]) -> Result<(), GitError> {
        let command: Vec<String> = if self.head(dir).is_ok() {
            vec!["restore".into(), "--staged".into(), "--".into()]
        } else {
            vec![
                "rm".into(),
                "--cached".into(),
                "-r".into(),
                "--quiet".into(),
                "--".into(),
            ]
        };
        for batch in paths.chunks(PATHS_PER_RUN) {
            let mut args = command.clone();
            args.extend(batch.iter().map(|path| top_level(path)));
            self.run(dir, args)?;
        }
        Ok(())
    }

    /// The commit checked out in `dir`: its abbreviated hash and subject.
    pub(crate) fn head_commit(&self, dir: &Path) -> Result<Commit, GitError> {
        let out = self.run(dir, ["log", "-1", "--format=%h%x00%s%x00%p"])?;
        let out = String::from_utf8_lossy(&out);
        let mut fields = out.trim_end_matches(['\r', '\n']).split('\0');
        let sha = fields.next().unwrap_or_default().to_owned();
        let subject = fields.next().unwrap_or_default().to_owned();
        let has_parent = fields
            .next()
            .is_some_and(|parents| !parents.trim().is_empty());
        Ok(Commit {
            sha,
            subject,
            has_parent,
        })
    }

    /// Push the checked-out branch: to its upstream if it has one, else
    /// to `origin` (or the only remote) as a new branch of the same name,
    /// which becomes its upstream (`git push -u`).
    pub fn push(&self, dir: &Path) -> Result<Pushed, GitError> {
        let branch = self.current_branch(dir)?;
        let upstream_remote = self
            .run(dir, ["config", "--get", &format!("branch.{branch}.remote")])
            .ok()
            .map(|out| String::from_utf8_lossy(&out).trim().to_owned())
            .filter(|remote| !remote.is_empty());
        if let Some(remote) = upstream_remote {
            self.run(dir, ["push", "--quiet"])?;
            return Ok(Pushed { remote, branch });
        }
        let remote = self
            .default_remote(dir)?
            .ok_or_else(|| GitError::Failed("This repository has no remote to push to.".into()))?;
        self.run(dir, ["push", "--quiet", "-u", &remote, &branch])?;
        Ok(Pushed { remote, branch })
    }

    /// Fast-forward the checked-out branch to its upstream (`git pull
    /// --ff-only`), returning how many commits it moved by. A branch that
    /// has gone its own way is refused, as git says.
    pub fn pull(&self, dir: &Path) -> Result<u64, GitError> {
        let before = self.head(dir)?;
        self.run(dir, ["pull", "--quiet", "--ff-only"])?;
        let after = self.head(dir)?;
        let out = self.run(dir, ["rev-list", "--count", &format!("{before}..{after}")])?;
        Ok(String::from_utf8_lossy(&out).trim().parse().unwrap_or(0))
    }

    /// Fetch the checked-out branch's remote (else `origin`, or the only
    /// remote), returning its name.
    pub fn fetch(&self, dir: &Path) -> Result<String, GitError> {
        let upstream_remote = self
            .current_branch(dir)
            .ok()
            .and_then(|branch| {
                self.run(dir, ["config", "--get", &format!("branch.{branch}.remote")])
                    .ok()
            })
            .map(|out| String::from_utf8_lossy(&out).trim().to_owned())
            .filter(|remote| !remote.is_empty());
        let remote = match upstream_remote {
            Some(remote) => remote,
            None => self.default_remote(dir)?.ok_or_else(|| {
                GitError::Failed("This repository has no remote to fetch from.".into())
            })?,
        };
        self.run(dir, ["fetch", "--quiet", &remote])?;
        Ok(remote)
    }

    /// Undo the last commit, keeping its changes staged, as Zed's
    /// Uncommit does (`git reset --soft HEAD^`): committing again makes
    /// the same commit, new files too. Returns the commit undone. A first
    /// commit cannot be undone.
    pub fn uncommit(&self, dir: &Path) -> Result<Commit, GitError> {
        let commit = self.head_commit(dir)?;
        if self
            .run(dir, ["rev-parse", "--verify", "--quiet", "HEAD^"])
            .is_err()
        {
            return Err(GitError::Failed(
                "The first commit has nothing before it to go back to.".into(),
            ));
        }
        self.run(dir, ["reset", "--quiet", "--soft", "HEAD^"])?;
        Ok(commit)
    }

    /// The checked-out branch's name; a detached HEAD is an error.
    fn current_branch(&self, dir: &Path) -> Result<String, GitError> {
        self.run(dir, ["symbolic-ref", "--quiet", "--short", "HEAD"])
            .map(|out| String::from_utf8_lossy(&out).trim().to_owned())
            .map_err(|_| {
                GitError::Failed("HEAD is not on a branch, so there is nothing to push.".into())
            })
    }

    /// The id of the commit `dir` has checked out; an error outside a
    /// repository, or in one with no commit.
    pub fn head(&self, dir: &Path) -> Result<String, GitError> {
        let out = self.run(dir, ["rev-parse", "HEAD"])?;
        Ok(String::from_utf8_lossy(&out).trim().to_owned())
    }

    /// The remote a new branch goes to: `origin`, else the only one.
    pub(crate) fn default_remote(&self, dir: &Path) -> Result<Option<String>, GitError> {
        let out = self.run(dir, ["remote"])?;
        let out = String::from_utf8_lossy(&out);
        let remotes: Vec<&str> = out
            .lines()
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .collect();
        Ok(if remotes.contains(&"origin") {
            Some("origin".to_owned())
        } else if let [only] = remotes[..] {
            Some(only.to_owned())
        } else {
            None
        })
    }
}

/// `path`, relative to the repository's root, as a pathspec that means
/// just that path wherever git runs in the repository.
/// The most paths one git command is given, so a long list (Stage All
/// over hundreds of files) stays under Windows' 32,767-character command
/// line.
const PATHS_PER_RUN: usize = 100;

fn top_level(path: &str) -> String {
    format!(":(top,literal){path}")
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn init(dir: &Path, git: &Git) {
        git.run(dir, ["init", "-q", "-b", "main"]).unwrap();
        git.run(dir, ["config", "user.email", "test@example.com"])
            .unwrap();
        git.run(dir, ["config", "user.name", "Test"]).unwrap();
    }

    /// A repository with one commit, and a bare `origin` it was pushed to.
    fn repo_with_origin() -> (tempfile::TempDir, Git) {
        let dir = tempfile::tempdir().unwrap();
        let git = Git::find().unwrap();
        let origin = dir.path().join("origin.git");
        let work = dir.path().join("work");
        fs::create_dir_all(&work).unwrap();
        git.run(
            dir.path(),
            ["init", "-q", "--bare", "-b", "main", "origin.git"],
        )
        .unwrap();
        init(&work, &git);
        fs::write(work.join("README.md"), "hello").unwrap();
        git.run(&work, ["add", "."]).unwrap();
        git.run(&work, ["commit", "-q", "-m", "first"]).unwrap();
        git.run(&work, ["remote", "add", "origin", origin.to_str().unwrap()])
            .unwrap();
        git.run(&work, ["push", "-q", "-u", "origin", "main"])
            .unwrap();
        (dir, git)
    }

    fn log(git: &Git, dir: &Path, range: &str) -> String {
        let out = git.run(dir, ["log", "--format=%s", range]).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn with_nothing_staged_every_tracked_change_is_committed() {
        let (dir, git) = repo_with_origin();
        let work = dir.path().join("work");
        fs::write(work.join("README.md"), "changed").unwrap();
        fs::write(work.join("new.txt"), "new").unwrap();
        let commit = git
            .commit(&work, "Change the readme\n\nAnd say why.")
            .unwrap();
        assert_eq!(commit.subject, "Change the readme");
        assert!(commit.sha.len() >= 7, "{}", commit.sha);
        let status = git.run(&work, ["status", "--porcelain"]).unwrap();
        assert_eq!(
            String::from_utf8(status).unwrap(),
            "?? new.txt\n",
            "a new file waits to be staged"
        );
        let body = git.run(&work, ["log", "-1", "--format=%b"]).unwrap();
        assert_eq!(String::from_utf8(body).unwrap().trim(), "And say why.");
    }

    #[test]
    fn what_is_staged_is_committed_and_nothing_else() {
        let (dir, git) = repo_with_origin();
        let work = dir.path().join("work");
        fs::create_dir(work.join("sub")).unwrap();
        fs::write(work.join("README.md"), "changed").unwrap();
        fs::write(work.join("sub").join("new.txt"), "new").unwrap();
        // Run from a folder inside the repository: paths are the root's.
        git.stage(&work.join("sub"), &["sub/new.txt".into()])
            .unwrap();
        git.commit(&work, "Add the new file").unwrap();
        let status = git.run(&work, ["status", "--porcelain"]).unwrap();
        assert_eq!(String::from_utf8(status).unwrap(), " M README.md\n");
    }

    #[test]
    fn unstaging_keeps_the_change_in_the_working_tree() {
        let (dir, git) = repo_with_origin();
        let work = dir.path().join("work");
        fs::write(work.join("README.md"), "changed").unwrap();
        git.stage(&work, &["README.md".into()]).unwrap();
        git.unstage(&work, &["README.md".into()]).unwrap();
        let status = git.run(&work, ["status", "--porcelain"]).unwrap();
        assert_eq!(String::from_utf8(status).unwrap(), " M README.md\n");

        let empty = tempfile::tempdir().unwrap();
        init(empty.path(), &git);
        fs::write(empty.path().join("a"), "a").unwrap();
        git.stage(empty.path(), &["a".into()]).unwrap();
        git.unstage(empty.path(), &["a".into()]).unwrap();
        let status = git.run(empty.path(), ["status", "--porcelain"]).unwrap();
        assert_eq!(
            String::from_utf8(status).unwrap(),
            "?? a\n",
            "before the first commit"
        );
    }

    #[test]
    fn uncommit_undoes_the_last_commit_and_keeps_its_change() {
        let (dir, git) = repo_with_origin();
        let work = dir.path().join("work");
        fs::write(work.join("README.md"), "changed").unwrap();
        git.commit(&work, "Change the readme").unwrap();
        fs::write(work.join("other.txt"), "x").unwrap();
        git.stage(&work, &["other.txt".into()]).unwrap();
        git.commit(&work, "Add other").unwrap();
        let undone = git.uncommit(&work).unwrap();
        assert_eq!(undone.subject, "Add other");
        assert_eq!(log(&git, &work, "-1").trim(), "Change the readme");
        // Its changes stay staged, a new file too, apart from what is not.
        fs::write(work.join("README.md"), "changed again").unwrap();
        let status = git.run(&work, ["status", "--porcelain"]).unwrap();
        assert_eq!(
            String::from_utf8(status).unwrap(),
            " M README.md\nA  other.txt\n"
        );
    }

    #[test]
    fn a_long_list_of_paths_is_staged_in_batches() {
        let (dir, git) = repo_with_origin();
        let work = dir.path().join("work");
        let paths: Vec<String> = (0..250).map(|n| format!("file-{n:03}.txt")).collect();
        for path in &paths {
            fs::write(work.join(path), "x").unwrap();
        }
        git.stage(&work, &paths).unwrap();
        let staged = git.run(&work, ["diff", "--cached", "--name-only"]).unwrap();
        assert_eq!(String::from_utf8(staged).unwrap().lines().count(), 250);
        git.unstage(&work, &paths).unwrap();
        let staged = git.run(&work, ["diff", "--cached", "--name-only"]).unwrap();
        assert!(staged.is_empty());
    }

    #[test]
    fn a_rename_unstaged_whole_leaves_no_half_staged() {
        let (dir, git) = repo_with_origin();
        let work = dir.path().join("work");
        git.run(&work, ["mv", "README.md", "READ.md"]).unwrap();
        git.unstage(&work, &["READ.md".into(), "README.md".into()])
            .unwrap();
        let staged = git.run(&work, ["diff", "--cached", "--name-only"]).unwrap();
        assert!(staged.is_empty(), "{}", String::from_utf8_lossy(&staged));
    }

    #[test]
    fn the_first_commit_cannot_be_undone() {
        let dir = tempfile::tempdir().unwrap();
        let git = Git::find().unwrap();
        init(dir.path(), &git);
        fs::write(dir.path().join("a"), "a").unwrap();
        git.stage(dir.path(), &["a".into()]).unwrap();
        let first = git.commit(dir.path(), "first").unwrap();
        assert!(!first.has_parent);
        assert!(git.uncommit(dir.path()).is_err());
    }

    #[test]
    fn fetch_reads_the_remote() {
        let (dir, git) = repo_with_origin();
        assert_eq!(git.fetch(&dir.path().join("work")).unwrap(), "origin");
    }

    #[test]
    fn nothing_to_commit_is_refused() {
        let (dir, git) = repo_with_origin();
        let err = git.commit(&dir.path().join("work"), "x").unwrap_err();
        assert_eq!(err.to_string(), "There is nothing to commit.");
    }

    #[test]
    fn a_failing_hook_stops_the_commit_with_what_it_said() {
        let (dir, git) = repo_with_origin();
        let work = dir.path().join("work");
        let hook = work.join(".git").join("hooks").join("pre-commit");
        fs::write(&hook, "#!/bin/sh\necho 'lint failed' >&2\nexit 1\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::write(work.join("README.md"), "changed").unwrap();
        let err = git.commit(&work, "x").unwrap_err();
        assert!(err.to_string().contains("lint failed"), "{err}");
    }

    #[test]
    fn a_new_branch_is_pushed_and_tracks_its_remote() {
        let (dir, git) = repo_with_origin();
        let work = dir.path().join("work");
        git.create_branch(&work, "oneiric/thread-2").unwrap();
        fs::write(work.join("README.md"), "changed").unwrap();
        git.commit(&work, "On the branch").unwrap();
        assert_eq!(
            git.push(&work).unwrap(),
            Pushed {
                remote: "origin".into(),
                branch: "oneiric/thread-2".into()
            }
        );
        let origin = dir.path().join("origin.git");
        assert_eq!(
            log(&git, &origin, "oneiric/thread-2").lines().next(),
            Some("On the branch")
        );
        // Its upstream is set: the next push goes there too.
        fs::write(work.join("README.md"), "again").unwrap();
        git.commit(&work, "Again").unwrap();
        git.push(&work).unwrap();
        assert_eq!(
            log(&git, &origin, "oneiric/thread-2").lines().next(),
            Some("Again")
        );
    }

    #[test]
    fn with_no_remote_a_push_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let git = Git::find().unwrap();
        init(dir.path(), &git);
        fs::write(dir.path().join("a"), "a").unwrap();
        git.stage(dir.path(), &["a".into()]).unwrap();
        git.commit(dir.path(), "first").unwrap();
        let err = git.push(dir.path()).unwrap_err();
        assert_eq!(err.to_string(), "This repository has no remote to push to.");
    }

    #[test]
    fn a_pull_fast_forwards_and_counts_the_commits() {
        let (dir, git) = repo_with_origin();
        let origin = dir.path().join("origin.git");
        let other = dir.path().join("other");
        git.run(
            dir.path(),
            ["clone", "-q", origin.to_str().unwrap(), "other"],
        )
        .unwrap();
        git.run(&other, ["config", "user.email", "o@example.com"])
            .unwrap();
        git.run(&other, ["config", "user.name", "Other"]).unwrap();
        for subject in ["second", "third"] {
            git.run(&other, ["commit", "-q", "--allow-empty", "-m", subject])
                .unwrap();
        }
        git.run(&other, ["push", "-q"]).unwrap();
        let work = dir.path().join("work");
        git.run(&work, ["fetch", "-q"]).unwrap();
        assert_eq!(git.pull(&work).unwrap(), 2);
        assert_eq!(log(&git, &work, "-1").trim(), "third");
    }
}
