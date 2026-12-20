//! What the git button runs (ADR 0017): moving the changes to a new
//! branch, committing every change, pushing the branch and pulling it.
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

    /// Stage every change in `dir`'s working tree, new files included and
    /// ignored ones left out (`git add -A`), and commit it with `message`.
    /// The user's hooks run as for any commit. Nothing to commit is an
    /// error.
    pub fn commit_all(&self, dir: &Path, message: &str) -> Result<Commit, GitError> {
        self.run(dir, ["add", "-A"])?;
        // `--quiet` exits 1 when something is staged, 0 when nothing is.
        if self.run(dir, ["diff", "--cached", "--quiet"]).is_ok() {
            return Err(GitError::Failed("There is nothing to commit.".into()));
        }
        self.run(dir, ["commit", "--quiet", "--cleanup=strip", "-m", message])?;
        self.head_commit(dir)
    }

    /// The commit checked out in `dir`: its abbreviated hash and subject.
    pub(crate) fn head_commit(&self, dir: &Path) -> Result<Commit, GitError> {
        let out = self.run(dir, ["log", "-1", "--format=%h%x00%s"])?;
        let out = String::from_utf8_lossy(&out);
        let (sha, subject) = out.trim_end().split_once('\0').unwrap_or((out.trim(), ""));
        Ok(Commit {
            sha: sha.to_owned(),
            subject: subject.to_owned(),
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

    /// The checked-out branch's name; a detached HEAD is an error.
    fn current_branch(&self, dir: &Path) -> Result<String, GitError> {
        self.run(dir, ["symbolic-ref", "--quiet", "--short", "HEAD"])
            .map(|out| String::from_utf8_lossy(&out).trim().to_owned())
            .map_err(|_| {
                GitError::Failed("HEAD is not on a branch, so there is nothing to push.".into())
            })
    }

    fn head(&self, dir: &Path) -> Result<String, GitError> {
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
    fn every_change_is_committed_with_the_message() {
        let (dir, git) = repo_with_origin();
        let work = dir.path().join("work");
        fs::write(work.join("README.md"), "changed").unwrap();
        fs::write(work.join("new.txt"), "new").unwrap();
        let commit = git
            .commit_all(&work, "Change the readme\n\nAnd add a file.")
            .unwrap();
        assert_eq!(commit.subject, "Change the readme");
        assert!(commit.sha.len() >= 7, "{}", commit.sha);
        let status = git.run(&work, ["status", "--porcelain"]).unwrap();
        assert!(status.is_empty(), "everything was committed");
        let body = git.run(&work, ["log", "-1", "--format=%b"]).unwrap();
        assert_eq!(String::from_utf8(body).unwrap().trim(), "And add a file.");
    }

    #[test]
    fn nothing_to_commit_is_refused() {
        let (dir, git) = repo_with_origin();
        let err = git.commit_all(&dir.path().join("work"), "x").unwrap_err();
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
        let err = git.commit_all(&work, "x").unwrap_err();
        assert!(err.to_string().contains("lint failed"), "{err}");
    }

    #[test]
    fn a_new_branch_is_pushed_and_tracks_its_remote() {
        let (dir, git) = repo_with_origin();
        let work = dir.path().join("work");
        git.create_branch(&work, "oneiric/thread-2").unwrap();
        fs::write(work.join("README.md"), "changed").unwrap();
        git.commit_all(&work, "On the branch").unwrap();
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
        git.commit_all(&work, "Again").unwrap();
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
        git.commit_all(dir.path(), "first").unwrap();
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
