//! What a thread's worktree starts from (ADR 0022): fetching `origin` and
//! finding its default branch, finding a branch to check out, and the
//! branches a user picks from.

use std::ffi::OsStr;
use std::path::Path;

use crate::{Git, GitError};

/// The remote a worktree's default branch, branches and pull requests
/// come from.
pub const ORIGIN: &str = "origin";

/// What a new worktree checks out ([`Git::add_worktree`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Checkout<'a> {
    /// A new branch `branch` from the commit `from` (`HEAD`, or
    /// `origin/main`), tracking nothing: its first push sets where it
    /// goes, under its own name.
    NewBranch { branch: &'a str, from: &'a str },
    /// The branch `branch` as it is: the local one, else `origin`'s,
    /// checked out as a local branch of the same name that tracks it, so
    /// a push goes back there.
    Existing { branch: &'a str },
}

/// A branch a worktree can check out ([`Git::branches`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchRef {
    /// Its name, without `origin/` for one only `origin` has.
    pub name: String,
    /// Whether there is a local branch of that name; else only `origin`
    /// has it.
    pub local: bool,
    /// The commit it is at; `None` when git did not say who made it when.
    pub commit: Option<TipCommit>,
}

/// The commit a branch is at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TipCommit {
    /// Its author's name.
    pub author: String,
    /// When it was committed, in milliseconds since the Unix epoch.
    pub committed_at_ms: u64,
    /// Its message's first line.
    pub subject: String,
}

/// What [`Git::branches`] asks of each branch, and reads back with
/// [`branch_line`]: its ref, then its commit, NUL between them.
const BRANCH_FORMAT: &str =
    "--format=%(refname)%00%(authorname)%00%(committerdate:unix)%00%(contents:subject)";

/// A branch's ref and commit from a line in [`BRANCH_FORMAT`].
fn branch_line(line: &str) -> (&str, Option<TipCommit>) {
    let mut fields = line.splitn(4, '\0');
    let name = fields.next().unwrap_or_default().trim();
    let commit = (|| {
        let author = fields.next()?;
        let seconds: u64 = fields.next()?.trim().parse().ok()?;
        Some(TipCommit {
            author: author.to_owned(),
            committed_at_ms: seconds.saturating_mul(1000),
            subject: fields.next()?.trim().to_owned(),
        })
    })();
    (name, commit)
}

impl Git {
    /// Whether the folder `dir` is in a git repository; an error if git
    /// could not say (the folder is gone, or git refuses its owner).
    pub fn is_repository(&self, dir: &Path) -> Result<bool, GitError> {
        // Its words are read, so in English whatever the user's language.
        let english = [("LC_ALL", OsStr::new("C"))];
        match self.run_env(dir, ["rev-parse", "--git-dir"], &english) {
            Ok(_) => Ok(true),
            Err(GitError::Failed(message)) if message.contains("not a git repository") => Ok(false),
            Err(err) => Err(err),
        }
    }

    /// Whether the repository at `repo` has a remote named [`ORIGIN`].
    pub fn has_origin(&self, repo: &Path) -> Result<bool, GitError> {
        self.has_remote(repo, ORIGIN)
    }

    /// The URL of `repo`'s remote `remote`, as configured (not rewritten
    /// by `url.<base>.insteadOf`, as `git remote get-url` would); `None` if
    /// it has no such remote.
    pub fn remote_url(&self, repo: &Path, remote: &str) -> Result<Option<String>, GitError> {
        if !self.has_remote(repo, remote)? {
            return Ok(None);
        }
        let out = self.run(repo, ["config", "--get", &format!("remote.{remote}.url")])?;
        Ok(Some(String::from_utf8_lossy(&out).trim().to_owned()))
    }

    fn has_remote(&self, repo: &Path, remote: &str) -> Result<bool, GitError> {
        let out = self.run(repo, ["remote"])?;
        Ok(String::from_utf8_lossy(&out)
            .lines()
            .any(|name| name.trim() == remote))
    }

    /// Fetch every branch of [`ORIGIN`], with git's own words if it
    /// cannot (offline, or signed out).
    pub fn fetch_origin(&self, repo: &Path) -> Result<(), GitError> {
        self.run(repo, ["fetch", "--quiet", ORIGIN])?;
        Ok(())
    }

    /// Fetch [`ORIGIN`]'s branch `branch` (a pull request's head) into
    /// `origin/<branch>`.
    pub fn fetch_origin_branch(&self, repo: &Path, branch: &str) -> Result<(), GitError> {
        refuse_option(branch)?;
        let refspec = format!("+refs/heads/{branch}:refs/remotes/{ORIGIN}/{branch}");
        self.run(repo, ["fetch", "--quiet", ORIGIN, &refspec])?;
        Ok(())
    }

    /// Whether the repository has fetched any branch of [`ORIGIN`]: none
    /// before anything was pushed there.
    pub fn origin_has_branches(&self, repo: &Path) -> Result<bool, GitError> {
        let found = self.run(
            repo,
            [
                "for-each-ref",
                "--count=1",
                &format!("refs/remotes/{ORIGIN}"),
            ],
        )?;
        Ok(!found.iter().all(u8::is_ascii_whitespace))
    }

    /// What `repo` has checked out: its current branch, or its commit's
    /// short name while on none; `None` if git cannot say.
    pub fn current(&self, repo: &Path) -> Option<String> {
        let name = |args: &[&str]| {
            let out = self.run(repo, args).ok()?;
            Some(String::from_utf8_lossy(&out).trim().to_owned()).filter(|name| !name.is_empty())
        };
        name(&["symbolic-ref", "--quiet", "--short", "HEAD"])
            .or_else(|| name(&["rev-parse", "--short", "HEAD"]))
    }

    /// [`ORIGIN`]'s default branch as the repository last saw it
    /// (`origin/main`), without the network; `None` if it is not known
    /// (no `origin`, or it was added without a clone or `remote set-head`).
    pub fn origin_default(&self, repo: &Path) -> Result<Option<String>, GitError> {
        Ok(self
            .run(
                repo,
                [
                    "symbolic-ref",
                    "--quiet",
                    "--short",
                    &format!("refs/remotes/{ORIGIN}/HEAD"),
                ],
            )
            .ok()
            .map(|out| String::from_utf8_lossy(&out).trim().to_owned())
            .filter(|name| !name.is_empty()))
    }

    /// [`ORIGIN`]'s default branch (`origin/main`): as last seen, else
    /// asked of `origin` itself (`git remote set-head --auto`, which
    /// remembers it).
    pub fn find_origin_default(&self, repo: &Path) -> Result<String, GitError> {
        if let Some(known) = self.origin_default(repo)? {
            return Ok(known);
        }
        self.run(repo, ["remote", "set-head", ORIGIN, "--auto"])?;
        self.origin_default(repo)?
            .ok_or_else(|| GitError::Failed(format!("{ORIGIN} has no default branch.")))
    }

    /// The default branch as something a new branch can start from
    /// (`origin/main`, or `refs/heads/main` where only this repository has
    /// it), without the network: [`Git::default_branch`]'s, `origin`'s side
    /// of it first.
    pub fn default_start(&self, repo: &Path, fallback: &str) -> Option<String> {
        let branch = self.default_branch(repo, fallback)?;
        match self.is_ref(repo, &format!("refs/remotes/{ORIGIN}/{branch}")) {
            Ok(true) => Some(format!("{ORIGIN}/{branch}")),
            // In full: a tag may have the same name.
            _ => Some(format!("refs/heads/{branch}")),
        }
    }

    /// Where a new branch from the branch `branch` starts: [`ORIGIN`]'s as
    /// last fetched ([`Git::fetch_origin_branch`] first for the latest),
    /// unless the local one has commits of its own or `origin` has none.
    pub fn base_start(&self, repo: &Path, branch: &str) -> Result<String, GitError> {
        refuse_option(branch)?;
        let on_origin = format!("{ORIGIN}/{branch}");
        let fetched = self.is_ref(repo, &format!("refs/remotes/{on_origin}"))?;
        let local = self.is_ref(repo, &format!("refs/heads/{branch}"))?;
        match (fetched, local) {
            (true, false) => Ok(on_origin),
            (true, true) if self.is_within(repo, branch, &on_origin)? => Ok(on_origin),
            // In full: a tag may have the same name.
            (_, true) => Ok(format!("refs/heads/{branch}")),
            (false, false) => Err(no_branch(branch)),
        }
    }

    /// Make a worktree of the repository at `repo` at `path` that checks
    /// out `checkout`. `path`'s parent folders are made as needed; `path`
    /// itself must not exist, a new branch must be new, and an existing
    /// one must not be checked out elsewhere, or git refuses. A new branch
    /// git made before the checkout failed is deleted again, unless git
    /// kept the worktree, so a retry finds none in its way. It copies nothing in: the files [`crate::WORKTREE_INCLUDE`]
    /// names are [`Git::copy_included`]'s.
    pub fn add_worktree(
        &self,
        repo: &Path,
        path: &Path,
        checkout: Checkout<'_>,
    ) -> Result<(), GitError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| GitError::Copy {
                path: parent.to_owned(),
                source,
            })?;
        }
        let path = path.to_string_lossy();
        match checkout {
            Checkout::NewBranch { branch, from } => {
                refuse_option(branch)?;
                refuse_option(from)?;
                let existed = self.has_branch(repo, branch)?;
                let added = self.run(
                    repo,
                    ["worktree", "add", "--no-track", "-b", branch, &path, from],
                );
                if let Err(err) = added {
                    // Why it failed is what the user needs. A branch that
                    // cannot be deleted is in use: git kept the worktree
                    // (a failing `post-checkout` hook), which a retry takes
                    // up.
                    if !existed {
                        let _ = self.delete_branch(repo, branch);
                    }
                    return Err(err);
                }
            }
            Checkout::Existing { branch } => {
                refuse_option(branch)?;
                if self.is_ref(repo, &format!("refs/heads/{branch}"))? {
                    self.run(repo, ["worktree", "add", &path, branch])?;
                } else if self.is_ref(repo, &format!("refs/remotes/{ORIGIN}/{branch}"))? {
                    let upstream = format!("{ORIGIN}/{branch}");
                    self.run(
                        repo,
                        ["worktree", "add", "--track", "-b", branch, &path, &upstream],
                    )?;
                } else {
                    return Err(no_branch(branch));
                }
            }
        }
        Ok(())
    }

    /// Whether every commit of the local branch `branch` is in `from`, so
    /// it has none of its own.
    fn is_within(&self, repo: &Path, branch: &str, from: &str) -> Result<bool, GitError> {
        let own = self.run(
            repo,
            [
                "rev-list",
                "--max-count=1",
                &format!("{from}..refs/heads/{branch}"),
            ],
        )?;
        Ok(own.iter().all(u8::is_ascii_whitespace))
    }

    /// Whether `repo` has the ref `name`, given in full.
    pub(crate) fn is_ref(&self, repo: &Path, name: &str) -> Result<bool, GitError> {
        Ok(self
            .run(repo, ["show-ref", "--verify", "--quiet", name])
            .is_ok())
    }

    /// The branches of `repo` a worktree can check out whose names hold
    /// `query` (in any case), at most `limit`: local ones, then
    /// [`ORIGIN`]'s that have no local branch of their name, each most
    /// recently committed to first. No network: `origin`'s are as last
    /// fetched.
    pub fn branches(
        &self,
        repo: &Path,
        query: &str,
        limit: usize,
    ) -> Result<Vec<BranchRef>, GitError> {
        let out = self.run(
            repo,
            [
                "for-each-ref",
                "--sort=-committerdate",
                BRANCH_FORMAT,
                "refs/heads",
                &format!("refs/remotes/{ORIGIN}"),
            ],
        )?;
        let out = String::from_utf8_lossy(&out);
        let remote_prefix = format!("refs/remotes/{ORIGIN}/");
        let local: Vec<&str> = out
            .lines()
            .filter_map(|line| branch_line(line).0.strip_prefix("refs/heads/"))
            .collect();
        let query = query.trim().to_lowercase();
        // A remote branch with a local one of its name is that one.
        let mut found: Vec<BranchRef> = Vec::new();
        for (full, commit) in out.lines().map(branch_line) {
            let (name, is_local) = if let Some(name) = full.strip_prefix("refs/heads/") {
                (name, true)
            } else if let Some(name) = full.strip_prefix(&remote_prefix) {
                if name == "HEAD" || local.contains(&name) {
                    continue;
                }
                (name, false)
            } else {
                continue;
            };
            if !name.to_lowercase().contains(&query) || found.iter().any(|b| b.name == name) {
                continue;
            }
            found.push(BranchRef {
                name: name.to_owned(),
                local: is_local,
                commit,
            });
        }
        // Stable: each of the two stays in date order.
        found.sort_by_key(|branch| !branch.local);
        found.truncate(limit);
        Ok(found)
    }
}

fn no_branch(branch: &str) -> GitError {
    GitError::Failed(format!("There is no branch {branch} here or on {ORIGIN}."))
}

/// A name git would take for an option is refused before git sees it.
fn refuse_option(name: &str) -> Result<(), GitError> {
    if name.starts_with('-') || name.trim().is_empty() {
        return Err(GitError::Failed(format!("{name:?} is not a branch name.")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use super::*;
    use crate::Listed;

    fn run(git: &Git, dir: &Path, args: &[&str]) -> String {
        String::from_utf8(git.run(dir, args).unwrap())
            .unwrap()
            .trim()
            .to_owned()
    }

    fn commit(git: &Git, dir: &Path, file: &str, message: &str) {
        fs::write(dir.join(file), message).unwrap();
        run(git, dir, &["add", "."]);
        run(git, dir, &["commit", "-q", "-m", message]);
    }

    /// A bare `origin` with `main` and `feature`, a clone of it at
    /// `work` (on `main`, knowing `origin/HEAD`), and a commit pushed to
    /// `origin/main` by someone else after the clone.
    struct Repos {
        _dir: tempfile::TempDir,
        git: Git,
        work: PathBuf,
        elsewhere: PathBuf,
    }

    fn repos() -> Repos {
        let dir = tempfile::tempdir().unwrap();
        let git = Git::find().unwrap();
        let root = dir.path();
        run(
            &git,
            root,
            &["init", "-q", "--bare", "-b", "main", "origin.git"],
        );
        let seed = root.join("seed");
        fs::create_dir_all(&seed).unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.email", "test@example.com"],
            &["config", "user.name", "Test"],
        ] {
            run(&git, &seed, args);
        }
        commit(&git, &seed, "README.md", "first");
        let origin = root.join("origin.git");
        run(
            &git,
            &seed,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        run(&git, &seed, &["push", "-q", "origin", "main"]);
        run(&git, &seed, &["switch", "-q", "-c", "feature"]);
        commit(&git, &seed, "feature.txt", "feature work");
        run(&git, &seed, &["push", "-q", "origin", "feature"]);
        run(&git, &seed, &["switch", "-q", "main"]);
        run(
            &git,
            root,
            &["clone", "-q", origin.to_str().unwrap(), "work"],
        );
        let work = root.join("work");
        run(&git, &work, &["config", "user.email", "test@example.com"]);
        run(&git, &work, &["config", "user.name", "Test"]);
        // Someone else moves origin's main on after the clone.
        commit(&git, &seed, "later.txt", "later on main");
        run(&git, &seed, &["push", "-q", "origin", "main"]);
        Repos {
            git,
            work,
            elsewhere: root.join("worktrees"),
            _dir: dir,
        }
    }

    fn subject(git: &Git, dir: &Path) -> String {
        run(git, dir, &["log", "-1", "--format=%s"])
    }

    #[test]
    fn a_new_branch_starts_from_origins_latest_default_after_a_fetch() {
        let Repos {
            git,
            work,
            elsewhere,
            _dir,
        } = repos();
        assert!(git.has_origin(&work).unwrap());
        git.fetch_origin(&work).unwrap();
        let from = git.find_origin_default(&work).unwrap();
        assert_eq!(from, "origin/main");
        let path = elsewhere.join("thread-2");
        git.add_worktree(
            &work,
            &path,
            Checkout::NewBranch {
                branch: "418-csv-emoji",
                from: &from,
            },
        )
        .unwrap();
        assert_eq!(subject(&git, &path), "later on main");
        assert_eq!(
            run(&git, &path, &["rev-parse", "--abbrev-ref", "HEAD"]),
            "418-csv-emoji"
        );
        // It tracks nothing, so its first push goes under its own name.
        assert!(
            git.run(&path, ["config", "--get", "branch.418-csv-emoji.remote"])
                .is_err()
        );
        assert_eq!(subject(&git, &work), "first", "the checkout is untouched");
    }

    /// A branch that was there before is the user's: refused, though it
    /// has nothing of its own, never built on, reset or deleted.
    #[test]
    fn a_new_branch_must_be_new() {
        let Repos {
            git,
            work,
            elsewhere,
            _dir,
        } = repos();
        git.fetch_origin(&work).unwrap();
        run(&git, &work, &["branch", "418-csv"]);
        let checkout = Checkout::NewBranch {
            branch: "418-csv",
            from: "origin/main",
        };
        let refused = git
            .add_worktree(&work, &elsewhere.join("thread-7"), checkout)
            .unwrap_err();
        assert!(refused.to_string().contains("already exists"), "{refused}");
        assert!(git.has_branch(&work, "418-csv").unwrap());
    }

    /// A checkout that fails after git made the branch leaves none, so a
    /// retry can make it.
    #[test]
    fn a_failed_checkout_leaves_no_branch() {
        let Repos {
            git,
            work,
            elsewhere,
            _dir,
        } = repos();
        fs::write(work.join(".gitattributes"), "*.txt filter=broken\n").unwrap();
        commit(&git, &work, "a.txt", "filtered");
        run(&git, &work, &["config", "filter.broken.smudge", "exit 1"]);
        run(&git, &work, &["config", "filter.broken.required", "true"]);
        let path = elsewhere.join("thread-8");
        let new = Checkout::NewBranch {
            branch: "419-csv",
            from: "HEAD",
        };
        git.add_worktree(&work, &path, new).unwrap_err();
        assert!(!git.has_branch(&work, "419-csv").unwrap());
        run(&git, &work, &["config", "--unset", "filter.broken.smudge"]);
        run(&git, &work, &["config", "filter.broken.required", "false"]);
        git.add_worktree(&work, &path, new).unwrap();
        assert_eq!(subject(&git, &path), "filtered");
    }

    /// A failing `post-checkout` hook is git's own words, not that the
    /// branch it left could not be deleted: git keeps that worktree.
    #[test]
    fn a_failing_hook_says_so() {
        let Repos {
            git,
            work,
            elsewhere,
            _dir,
        } = repos();
        let hook = work.join(".git/hooks/post-checkout");
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        fs::write(&hook, "#!/bin/sh\necho lfs is missing >&2\nexit 2\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path = elsewhere.join("thread-10");
        let new = Checkout::NewBranch {
            branch: "420-csv",
            from: "HEAD",
        };
        let err = git.add_worktree(&work, &path, new).unwrap_err();
        assert!(err.to_string().contains("lfs is missing"), "{err}");
        assert_eq!(git.listed(&work, &path).unwrap(), Listed::Worktree);
    }

    #[test]
    fn what_is_checked_out_is_a_branch_or_a_commit() {
        let Repos {
            git, work, _dir, ..
        } = repos();
        assert_eq!(git.current(&work).as_deref(), Some("main"));
        run(&git, &work, &["switch", "-q", "--detach"]);
        let commit = run(&git, &work, &["rev-parse", "--short", "HEAD"]);
        assert_eq!(git.current(&work), Some(commit));
    }

    /// With an `origin` nothing was ever pushed to, there is no branch of
    /// it to start from.
    #[test]
    fn an_origin_with_nothing_pushed_has_no_branches() {
        let Repos {
            git, work, _dir, ..
        } = repos();
        assert!(git.origin_has_branches(&work).unwrap());
        run(&git, _dir.path(), &["init", "-q", "--bare", "empty.git"]);
        run(&git, _dir.path(), &["init", "-q", "fresh"]);
        let fresh = _dir.path().join("fresh");
        let empty = _dir.path().join("empty.git");
        run(
            &git,
            &fresh,
            &["remote", "add", "origin", empty.to_str().unwrap()],
        );
        git.fetch_origin(&fresh).unwrap();
        assert!(!git.origin_has_branches(&fresh).unwrap());
    }

    #[test]
    fn a_folder_with_no_git_is_no_repository() {
        let Repos {
            git, work, _dir, ..
        } = repos();
        assert!(git.is_repository(&work).unwrap());
        let plain = tempfile::tempdir().unwrap();
        assert!(!git.is_repository(plain.path()).unwrap());
        assert!(git.is_repository(&plain.path().join("gone")).is_err());
    }

    #[test]
    fn origins_default_is_asked_of_origin_when_it_is_not_known() {
        let Repos {
            git, work, _dir, ..
        } = repos();
        run(&git, &work, &["remote", "set-head", "origin", "--delete"]);
        assert_eq!(git.origin_default(&work).unwrap(), None);
        assert_eq!(git.find_origin_default(&work).unwrap(), "origin/main");
        assert_eq!(
            git.origin_default(&work).unwrap().as_deref(),
            Some("origin/main")
        );
    }

    #[test]
    fn a_new_branch_can_start_from_the_fallback() {
        let Repos {
            git, work, _dir, ..
        } = repos();
        let start = |fallback: &str| git.default_start(&work, fallback);
        assert_eq!(start("feature").as_deref(), Some("origin/main"));
        run(&git, &work, &["remote", "set-head", "origin", "--delete"]);
        assert_eq!(start("feature").as_deref(), Some("origin/feature"));
        run(&git, &work, &["branch", "mine"]);
        assert_eq!(start("mine").as_deref(), Some("refs/heads/mine"));
        assert_eq!(start("gone").as_deref(), Some("origin/main"));
    }

    #[test]
    fn an_existing_branch_only_origin_has_is_checked_out_tracking_it() {
        let Repos {
            git,
            work,
            elsewhere,
            _dir,
        } = repos();
        git.fetch_origin_branch(&work, "feature").unwrap();
        let path = elsewhere.join("thread-3");
        git.add_worktree(&work, &path, Checkout::Existing { branch: "feature" })
            .unwrap();
        assert_eq!(subject(&git, &path), "feature work");
        assert_eq!(
            run(&git, &path, &["rev-parse", "--abbrev-ref", "@{upstream}"]),
            "origin/feature",
            "a push updates origin's branch, and its pull request"
        );
    }

    #[test]
    fn a_local_branch_is_checked_out_as_it_is() {
        let Repos {
            git,
            work,
            elsewhere,
            _dir,
        } = repos();
        run(&git, &work, &["switch", "-q", "-c", "mine"]);
        commit(&git, &work, "mine.txt", "my work");
        run(&git, &work, &["switch", "-q", "main"]);
        let path = elsewhere.join("thread-4");
        git.add_worktree(&work, &path, Checkout::Existing { branch: "mine" })
            .unwrap();
        assert_eq!(subject(&git, &path), "my work");
        let missing = git
            .add_worktree(
                &work,
                &elsewhere.join("thread-5"),
                Checkout::Existing { branch: "nope" },
            )
            .unwrap_err();
        assert_eq!(
            missing.to_string(),
            "There is no branch nope here or on origin."
        );
        let option = git
            .add_worktree(
                &work,
                &elsewhere.join("thread-6"),
                Checkout::Existing { branch: "--force" },
            )
            .unwrap_err();
        assert!(option.to_string().contains("not a branch name"), "{option}");
    }

    #[test]
    fn branches_are_local_ones_then_origins_others_matching_the_query() {
        let Repos {
            git, work, _dir, ..
        } = repos();
        run(&git, &work, &["switch", "-q", "-c", "Fix-CSV"]);
        commit(&git, &work, "fix.txt", "fix");
        run(&git, &work, &["switch", "-q", "main"]);
        let names = |query: &str, limit: usize| -> Vec<(String, bool)> {
            git.branches(&work, query, limit)
                .unwrap()
                .into_iter()
                .map(|branch| (branch.name, branch.local))
                .collect()
        };
        let all = names("", 10);
        assert_eq!(all[0], ("Fix-CSV".to_owned(), true), "newest first");
        assert!(all.contains(&("main".to_owned(), true)));
        assert!(all.contains(&("feature".to_owned(), false)));
        assert!(!all.iter().any(|(name, _)| name == "HEAD"));
        assert_eq!(all.iter().filter(|(name, _)| name == "main").count(), 1);
        assert_eq!(names("csv", 10), [("Fix-CSV".to_owned(), true)]);
        // Each says who committed to it last, when, and what.
        let fix = git.branches(&work, "csv", 1).unwrap().remove(0);
        let commit = fix.commit.unwrap();
        assert_eq!(
            commit.author,
            run(&git, &work, &["log", "-1", "--format=%an", "Fix-CSV"])
        );
        assert_eq!(commit.subject, "fix");
        assert_eq!(
            (commit.committed_at_ms / 1000).to_string(),
            run(&git, &work, &["log", "-1", "--format=%ct", "Fix-CSV"])
        );
        assert_eq!(names("", 1).len(), 1);
        // However many of origin's were committed to later, the local ones
        // come first.
        run(&git, &work, &["switch", "-q", "-c", "later"]);
        let later = "--date=2040-01-01T00:00:00Z";
        run(
            &git,
            &work,
            &["commit", "-q", "--allow-empty", later, "-m", "later"],
        );
        let by_date = ["rebase", "-q", "--committer-date-is-author-date", "-f"];
        run(&git, &work, &[&by_date[..], &["HEAD~1"]].concat());
        let name = "refs/remotes/origin/later";
        run(&git, &work, &["update-ref", name, "later"]);
        run(&git, &work, &["switch", "-q", "main"]);
        run(&git, &work, &["branch", "-q", "-D", "later"]);
        let all = names("", 10);
        assert_eq!(all[2], ("later".to_owned(), false), "{all:?}");
        assert!(names("", 2).iter().all(|(_, local)| *local));
        assert!(
            git.remote_url(&work, "origin")
                .unwrap()
                .unwrap()
                .ends_with("origin.git")
        );
        assert_eq!(git.remote_url(&work, "upstream").unwrap(), None);
    }
}
