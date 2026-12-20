//! Merging a thread's branch into the repository's default branch
//! locally, without a pull request (ADR 0018; the design canvas's board 4).
//!
//! The result is made in the thread's own worktree, never in the user's
//! folder: squashed or merged with `git merge-tree --write-tree` and
//! `git commit-tree` (no working tree touched, so a conflict leaves
//! nothing to abort), or rebased there with `git rebase` (aborted on a
//! conflict). Then the default branch is fast-forwarded to it: with
//! `git merge --ff-only` where it is checked out (the project's own
//! folder, as a rule), which must have no local changes; with
//! `git update-ref`, guarded by its old value, where it is checked out
//! nowhere. So the default branch only ever moves forward, and the user's
//! folder only ever by a fast-forward.

use std::path::{Path, PathBuf};

use crate::{Git, GitError, refusal};

/// How the branch's commits go into the default branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeStrategy {
    /// One new commit on the default branch holding all of them.
    Squash,
    /// The branch rebased onto the default branch, every commit kept.
    Rebase,
    /// A merge commit whose parents are the default branch and the branch.
    MergeCommit,
}

/// What a merge did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Merged {
    /// The branch merged into (the default branch).
    pub into: String,
    /// The default branch's new commit, abbreviated.
    pub sha: String,
    /// How many commits the default branch moved by.
    pub commits: u64,
}

impl Git {
    /// Merge the branch checked out in `dir` into the local branch `into`
    /// with `strategy`. A squash or merge commit gets `message` (a merge
    /// commit without one gets git's own `Merge branch '…'`). Refused
    /// while `dir` has uncommitted changes, when the branch has nothing
    /// `into` lacks, where `into` is checked out with local changes, and
    /// on a conflict, which names the files and changes nothing.
    pub fn merge_into(
        &self,
        dir: &Path,
        into: &str,
        strategy: MergeStrategy,
        message: Option<&str>,
    ) -> Result<Merged, GitError> {
        let branch = self.current_branch(dir).map_err(|_| {
            GitError::Failed("HEAD is not on a branch, so there is nothing to merge.".into())
        })?;
        if branch == into {
            return Err(GitError::Failed(format!(
                "{branch} is the branch it would merge into."
            )));
        }
        if self.has_changes(dir, true)? {
            return Err(GitError::Failed(
                "Commit or discard the uncommitted changes first: only commits are merged.".into(),
            ));
        }
        let target = format!("refs/heads/{into}");
        let old = self
            .run(dir, ["rev-parse", "--verify", "--quiet", &target])
            .map(|out| String::from_utf8_lossy(&out).trim().to_owned())
            .map_err(|_| GitError::Failed(format!("There is no local branch {into}.")))?;
        if self.count(dir, &format!("{old}..HEAD"))? == 0 {
            return Err(GitError::Failed(format!(
                "{branch} has nothing that {into} does not have."
            )));
        }
        // Checked where it is before anything is made, so a refusal there
        // leaves even a rebase undone.
        let checkout = self.checked_out_at(dir, &target)?;
        if let Some(checkout) = &checkout
            && self.has_changes(checkout, false)?
        {
            return Err(GitError::Failed(format!(
                "{into} has uncommitted changes in {}; commit or stash them first.",
                checkout.display()
            )));
        }
        let new = match strategy {
            MergeStrategy::Rebase => self.rebased(dir, into)?,
            MergeStrategy::Squash => {
                let tree = self.merged_tree(dir, &old)?;
                let message = message.unwrap_or(&branch);
                self.commit_tree(dir, &tree, &[&old], message)?
            }
            MergeStrategy::MergeCommit => {
                let tree = self.merged_tree(dir, &old)?;
                let default = format!("Merge branch '{branch}'");
                let message = message.unwrap_or(&default);
                self.commit_tree(dir, &tree, &[&old, "HEAD"], message)?
            }
        };
        match &checkout {
            Some(checkout) => {
                self.run(checkout, ["merge", "--quiet", "--ff-only", &new])?;
            }
            None => {
                let reason = format!("oneiric: merge {branch}");
                self.run(dir, ["update-ref", "-m", &reason, &target, &new, &old])?;
            }
        }
        let sha = self.run(dir, ["rev-parse", "--short", &new])?;
        Ok(Merged {
            into: into.to_owned(),
            sha: String::from_utf8_lossy(&sha).trim().to_owned(),
            commits: self.count(dir, &format!("{old}..{new}"))?,
        })
    }

    /// Push the local branch `branch` to its remote: the one it tracks,
    /// else `origin` (or the only remote).
    pub fn push_branch(&self, dir: &Path, branch: &str) -> Result<crate::Pushed, GitError> {
        let tracked = self
            .run(dir, ["config", "--get", &format!("branch.{branch}.remote")])
            .ok()
            .map(|out| String::from_utf8_lossy(&out).trim().to_owned())
            .filter(|remote| !remote.is_empty());
        let remote = match tracked {
            Some(remote) => remote,
            None => self.default_remote(dir)?.ok_or_else(|| {
                GitError::Failed("This repository has no remote to push to.".into())
            })?,
        };
        let refspec = format!("refs/heads/{branch}:refs/heads/{branch}");
        self.run(dir, ["push", "--quiet", &remote, &refspec])?;
        Ok(crate::Pushed {
            remote,
            branch: branch.to_owned(),
        })
    }

    /// The repository's main worktree (its own folder), where any of its
    /// worktrees can be removed from.
    pub fn main_worktree(&self, dir: &Path) -> Result<PathBuf, GitError> {
        self.worktrees(dir)?
            .into_iter()
            .next()
            .map(|(path, _)| path)
            .ok_or_else(|| GitError::Failed("git listed no worktree.".into()))
    }

    /// Commits in `range`.
    fn count(&self, dir: &Path, range: &str) -> Result<u64, GitError> {
        let out = self.run(dir, ["rev-list", "--count", range])?;
        Ok(String::from_utf8_lossy(&out).trim().parse().unwrap_or(0))
    }

    /// Whether `dir` differs from its last commit: in tracked files, and
    /// in untracked ones too if `untracked`.
    fn has_changes(&self, dir: &Path, untracked: bool) -> Result<bool, GitError> {
        let which = if untracked {
            "--untracked-files=normal"
        } else {
            "--untracked-files=no"
        };
        let out = self.run(dir, ["status", "--porcelain", which])?;
        Ok(!out.iter().all(u8::is_ascii_whitespace))
    }

    /// Each worktree of `dir`'s repository, the main one first, with the
    /// branch it has checked out (`refs/heads/…`), if any.
    fn worktrees(&self, dir: &Path) -> Result<Vec<(PathBuf, Option<String>)>, GitError> {
        let out = self.run(dir, ["worktree", "list", "--porcelain", "-z"])?;
        let mut listed = Vec::new();
        for field in out.split(|byte| *byte == 0) {
            let field = String::from_utf8_lossy(field);
            if let Some(path) = field.strip_prefix("worktree ") {
                listed.push((PathBuf::from(path), None));
            } else if let (Some(branch), Some(last)) =
                (field.strip_prefix("branch "), listed.last_mut())
            {
                last.1 = Some(branch.to_owned());
            }
        }
        Ok(listed)
    }

    /// The worktree where `reference` is checked out, if one is.
    fn checked_out_at(&self, dir: &Path, reference: &str) -> Result<Option<PathBuf>, GitError> {
        Ok(self
            .worktrees(dir)?
            .into_iter()
            .find(|(_, branch)| branch.as_deref() == Some(reference))
            .map(|(path, _)| path))
    }

    /// The tree of `HEAD` merged with `base`, or the files that conflict.
    fn merged_tree(&self, dir: &Path, base: &str) -> Result<String, GitError> {
        let finished = self.output(
            dir,
            [
                "-c",
                "core.quotePath=false",
                "merge-tree",
                "--write-tree",
                "--name-only",
                "--no-messages",
                base,
                "HEAD",
            ],
        )?;
        let out = String::from_utf8_lossy(&finished.stdout);
        let mut lines = out.lines().filter(|line| !line.is_empty());
        match finished.code {
            Some(0) => lines
                .next()
                .map(str::to_owned)
                .ok_or_else(|| GitError::Failed("git merge-tree wrote no tree.".into())),
            // 1: it merged, with conflicts; the files follow the tree.
            Some(1) => Err(conflicts(lines.skip(1))),
            _ => Err(refusal(&finished)),
        }
    }

    /// A new commit of `tree` with `parents` and `message`.
    fn commit_tree(
        &self,
        dir: &Path,
        tree: &str,
        parents: &[&str],
        message: &str,
    ) -> Result<String, GitError> {
        let mut args = vec!["commit-tree", tree];
        for parent in parents {
            args.extend(["-p", parent]);
        }
        args.extend(["-m", message]);
        let out = self.run(dir, args)?;
        Ok(String::from_utf8_lossy(&out).trim().to_owned())
    }

    /// Rebase the branch checked out in `dir` onto `onto`, and return its
    /// new head. A conflict aborts the rebase, which leaves the branch as
    /// it was.
    fn rebased(&self, dir: &Path, onto: &str) -> Result<String, GitError> {
        if let Err(err) = self.run(dir, ["rebase", "--quiet", onto]) {
            let conflicted = self
                .run(
                    dir,
                    [
                        "-c",
                        "core.quotePath=false",
                        "diff",
                        "--name-only",
                        "--diff-filter=U",
                    ],
                )
                .unwrap_or_default();
            let _ = self.run(dir, ["rebase", "--abort"]);
            let conflicted = String::from_utf8_lossy(&conflicted).into_owned();
            let mut files = conflicted
                .lines()
                .filter(|line| !line.is_empty())
                .peekable();
            return Err(if files.peek().is_some() {
                conflicts(files)
            } else {
                err
            });
        }
        self.head(dir)
    }
}

/// The refusal for a merge that conflicts in `files`.
fn conflicts<'a>(files: impl Iterator<Item = &'a str>) -> GitError {
    let files: Vec<&str> = files.collect();
    GitError::Failed(format!(
        "It conflicts with the default branch in {}. Nothing was merged.",
        files.join(", ")
    ))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    /// A repository on `main` with one commit, in `dir/repo`, and a
    /// worktree on `oneiric/thread-1` at `dir/wt` with `commits` commits of
    /// its own, each adding a file.
    fn repo_with_worktree(commits: usize) -> (tempfile::TempDir, Git, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let git = Git::find().unwrap();
        let repo = dir.path().join("repo");
        let wt = dir.path().join("wt");
        fs::create_dir_all(&repo).unwrap();
        git.run(&repo, ["init", "-q", "-b", "main"]).unwrap();
        configure(&git, &repo);
        fs::write(repo.join("README.md"), "hello\n").unwrap();
        git.run(&repo, ["add", "."]).unwrap();
        git.run(&repo, ["commit", "-q", "-m", "first"]).unwrap();
        git.add_worktree(&repo, &wt, "oneiric/thread-1").unwrap();
        for i in 0..commits {
            fs::write(wt.join(format!("f{i}.txt")), "x\n").unwrap();
            git.commit_all(&wt, &format!("Add f{i}")).unwrap();
        }
        (dir, git, repo, wt)
    }

    fn configure(git: &Git, dir: &Path) {
        git.run(dir, ["config", "user.email", "test@example.com"])
            .unwrap();
        git.run(dir, ["config", "user.name", "Test"]).unwrap();
    }

    fn subjects(git: &Git, dir: &Path, range: &str) -> Vec<String> {
        let out = git.run(dir, ["log", "--format=%s", range]).unwrap();
        String::from_utf8(out)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn parents(git: &Git, dir: &Path, rev: &str) -> usize {
        let out = git.run(dir, ["log", "-1", "--format=%P", rev]).unwrap();
        String::from_utf8(out).unwrap().split_whitespace().count()
    }

    /// Board 4's default: one commit on main with the message given, and
    /// main checked out in the project's folder moves to it there.
    #[test]
    fn a_squash_makes_one_commit_and_fast_forwards_the_projects_folder() {
        let (_dir, git, repo, wt) = repo_with_worktree(3);
        let merged = git
            .merge_into(
                &wt,
                "main",
                MergeStrategy::Squash,
                Some("Add the files\n\nAll three."),
            )
            .unwrap();
        assert_eq!(merged.into, "main");
        assert_eq!(merged.commits, 1);
        assert_eq!(subjects(&git, &repo, "main"), ["Add the files", "first"]);
        assert_eq!(parents(&git, &repo, "main"), 1);
        assert!(repo.join("f2.txt").exists(), "the folder's files moved too");
        assert!(!git.has_changes(&repo, true).unwrap());
        let head = git.run(&repo, ["rev-parse", "--short", "HEAD"]).unwrap();
        assert_eq!(String::from_utf8(head).unwrap().trim(), merged.sha);
    }

    #[test]
    fn a_rebase_keeps_every_commit_on_top_of_main() {
        let (_dir, git, repo, wt) = repo_with_worktree(2);
        // main moved on meanwhile, in another file.
        fs::write(repo.join("other.txt"), "o\n").unwrap();
        git.commit_all(&repo, "Other work").unwrap();
        let merged = git
            .merge_into(&wt, "main", MergeStrategy::Rebase, None)
            .unwrap();
        assert_eq!(merged.commits, 2);
        assert_eq!(
            subjects(&git, &repo, "main"),
            ["Add f1", "Add f0", "Other work", "first"]
        );
        assert_eq!(
            subjects(&git, &wt, "HEAD"),
            subjects(&git, &repo, "main"),
            "the thread's branch is main now"
        );
    }

    #[test]
    fn a_merge_commit_has_both_parents_and_gits_message() {
        let (_dir, git, repo, wt) = repo_with_worktree(2);
        let merged = git
            .merge_into(&wt, "main", MergeStrategy::MergeCommit, None)
            .unwrap();
        assert_eq!(merged.commits, 3, "two commits and the merge");
        assert_eq!(parents(&git, &repo, "main"), 2);
        assert_eq!(
            subjects(&git, &repo, "-1")[0],
            "Merge branch 'oneiric/thread-1'"
        );
    }

    /// Board 9 resolves conflicts later; for now nothing changes and the
    /// files are named.
    #[test]
    fn a_conflict_names_the_files_and_changes_nothing() {
        for strategy in [
            MergeStrategy::Squash,
            MergeStrategy::Rebase,
            MergeStrategy::MergeCommit,
        ] {
            let (_dir, git, repo, wt) = repo_with_worktree(0);
            fs::write(wt.join("README.md"), "thread\n").unwrap();
            git.commit_all(&wt, "Thread's readme").unwrap();
            fs::write(repo.join("README.md"), "main\n").unwrap();
            git.commit_all(&repo, "Main's readme").unwrap();
            let main_before = subjects(&git, &repo, "main");
            let branch_before = subjects(&git, &wt, "HEAD");
            let err = git
                .merge_into(&wt, "main", strategy, Some("x"))
                .unwrap_err();
            assert!(
                err.to_string().contains("conflicts") && err.to_string().contains("README.md"),
                "{strategy:?}: {err}"
            );
            assert_eq!(subjects(&git, &repo, "main"), main_before);
            assert_eq!(subjects(&git, &wt, "HEAD"), branch_before);
            assert!(!git.has_changes(&wt, true).unwrap(), "{strategy:?}");
            assert!(!git.has_changes(&repo, true).unwrap(), "{strategy:?}");
        }
    }

    #[test]
    fn local_changes_where_main_is_checked_out_are_refused() {
        let (_dir, git, repo, wt) = repo_with_worktree(1);
        fs::write(repo.join("README.md"), "edited\n").unwrap();
        let err = git
            .merge_into(&wt, "main", MergeStrategy::Rebase, None)
            .unwrap_err();
        assert!(err.to_string().contains("uncommitted changes"), "{err}");
        assert_eq!(subjects(&git, &repo, "main"), ["first"]);
        assert_eq!(parents(&git, &wt, "HEAD"), 1);
    }

    #[test]
    fn uncommitted_work_in_the_worktree_or_nothing_new_is_refused() {
        let (_dir, git, _repo, wt) = repo_with_worktree(0);
        let err = git
            .merge_into(&wt, "main", MergeStrategy::Squash, None)
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "oneiric/thread-1 has nothing that main does not have."
        );
        fs::write(wt.join("new.txt"), "n\n").unwrap();
        let err = git
            .merge_into(&wt, "main", MergeStrategy::Squash, None)
            .unwrap_err();
        assert!(err.to_string().contains("uncommitted"), "{err}");
    }

    #[test]
    fn main_checked_out_nowhere_has_its_ref_moved() {
        let (_dir, git, repo, wt) = repo_with_worktree(1);
        git.run(&repo, ["switch", "-q", "-c", "elsewhere"]).unwrap();
        git.merge_into(&wt, "main", MergeStrategy::Squash, Some("Squashed"))
            .unwrap();
        assert_eq!(subjects(&git, &repo, "main"), ["Squashed", "first"]);
        assert_eq!(subjects(&git, &repo, "HEAD"), ["first"], "untouched");
    }

    /// A squash's message is drafted from what the branch brings.
    #[test]
    fn what_the_branch_brings_is_described_with_its_own_subjects() {
        let (_dir, git, repo, wt) = repo_with_worktree(2);
        fs::write(repo.join("other.txt"), "o\n").unwrap();
        git.commit_all(&repo, "Other work").unwrap();
        let changes = git
            .branch_changes_to_describe(&wt, "main", 100_000)
            .unwrap();
        assert_eq!(changes.recent_subjects, ["Add f1", "Add f0"]);
        assert!(changes.stat.contains("f0.txt") && changes.stat.contains("f1.txt"));
        assert!(
            !changes.diff.contains("other.txt"),
            "main's own work is not"
        );
        assert!(!changes.is_empty());
    }

    #[test]
    fn main_is_pushed_to_its_remote() {
        let (dir, git, repo, wt) = repo_with_worktree(1);
        git.run(
            dir.path(),
            ["init", "-q", "--bare", "-b", "main", "origin.git"],
        )
        .unwrap();
        let origin = dir.path().join("origin.git");
        git.run(&repo, ["remote", "add", "origin", origin.to_str().unwrap()])
            .unwrap();
        git.merge_into(&wt, "main", MergeStrategy::Squash, Some("Squashed"))
            .unwrap();
        let pushed = git.push_branch(&wt, "main").unwrap();
        assert_eq!(pushed.remote, "origin");
        assert_eq!(subjects(&git, &origin, "main"), ["Squashed", "first"]);
        assert_eq!(
            git.main_worktree(&wt).unwrap().file_name(),
            repo.file_name()
        );
    }
}
