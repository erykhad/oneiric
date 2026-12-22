//! Where a folder's branch goes when it is pushed: the remote's URL and
//! the branch's name there, so its pull request can be looked up
//! (ADR 0020).

use std::path::Path;

use crate::{Git, GitError};

/// The branch checked out in a folder, and where it is pushed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushTarget {
    /// The branch checked out.
    pub branch: String,
    /// Its name on the remote: its upstream's, else the same name (where
    /// a first push puts it), as while its upstream is only what it was
    /// started from.
    pub remote_branch: String,
    /// The URL of the remote it is pushed to, as configured: its
    /// upstream's, else `origin` or the only remote.
    pub remote_url: String,
}

/// Where the branches that worked in a worktree are pushed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorktreeTargets {
    /// Newest first.
    pub targets: Vec<PushTarget>,
    /// The first is the branch checked out now.
    pub current: bool,
}

/// The most branches a worktree is said to have had checked out.
const MAX_BRANCHES: usize = 20;

impl Git {
    /// Where the branch checked out in `dir` is pushed; `None` when the
    /// head is detached or there is no remote to push to. Two git calls,
    /// since it is read for every thread on every round of the pull
    /// request monitor: the branch, then every remote's URL and every
    /// branch's upstream from the configuration at once (a third when its
    /// upstream has another name).
    pub fn push_target(&self, dir: &Path) -> Result<Option<PushTarget>, GitError> {
        let Some(branch) = self.checked_out(dir)? else {
            return Ok(None);
        };
        Ok(self.target(dir, &self.remotes(dir), &branch))
    }

    /// Where each branch that worked in worktree `dir` is pushed, newest
    /// first, those with nowhere to go left out; and whether the first is
    /// the one checked out. The branches are read from the worktree's own
    /// `HEAD` log, which git keeps apart from every other worktree's:
    /// each branch switched to or from, and each name one had before it
    /// was renamed. Only for a worktree one thread has to itself: a shared
    /// checkout's log holds everybody's branches.
    pub fn worktree_push_targets(&self, dir: &Path) -> Result<WorktreeTargets, GitError> {
        let current = self.checked_out(dir)?;
        // Fails with no log (`core.logAllRefUpdates` off, no commit yet).
        let log = self
            .run(dir, ["log", "--walk-reflogs", "--format=%gs", "HEAD", "--"])
            .unwrap_or_default();
        let log = String::from_utf8_lossy(&log);
        let mut branches: Vec<&str> = current.as_deref().into_iter().collect();
        for name in log.lines().flat_map(branches_in) {
            if branches.len() == MAX_BRANCHES {
                break;
            }
            if !branches.contains(&name) {
                branches.push(name);
            }
        }
        let remotes = self.remotes(dir);
        let targets: Vec<PushTarget> = branches
            .into_iter()
            .filter_map(|branch| self.target(dir, &remotes, branch))
            .collect();
        Ok(WorktreeTargets {
            current: targets
                .first()
                .is_some_and(|target| Some(&target.branch) == current.as_ref()),
            targets,
        })
    }

    /// The branch checked out in `dir`, or the one being rebased there,
    /// which detaches the head until it ends; `None` when the head is
    /// detached for good.
    fn checked_out(&self, dir: &Path) -> Result<Option<String>, GitError> {
        // Exits 1 when the head is detached.
        let head = self.run_with(
            dir,
            ["symbolic-ref", "--short", "-q", "HEAD"],
            &[],
            None,
            &[0, 1],
        )?;
        let branch = String::from_utf8_lossy(&head).trim().to_owned();
        if !branch.is_empty() {
            return Ok(Some(branch));
        }
        let files = self.run(
            dir,
            [
                "rev-parse",
                "--git-path",
                "rebase-merge/head-name",
                "--git-path",
                "rebase-apply/head-name",
            ],
        )?;
        Ok(String::from_utf8_lossy(&files)
            .lines()
            .filter_map(|file| std::fs::read_to_string(dir.join(file.trim())).ok())
            .find_map(|name| Some(name.trim().strip_prefix("refs/heads/")?.to_owned())))
    }

    /// Where `branch` is pushed. Git makes the branch a new one starts
    /// from its upstream (`git switch -c topic origin/main`), and pushing
    /// it by name leaves that be: such an upstream says where it started,
    /// not where it goes.
    fn target(&self, dir: &Path, remotes: &Remotes, branch: &str) -> Option<PushTarget> {
        let mut target = remotes.target(branch)?;
        if target.remote_branch != branch
            && self
                .started_from(dir, branch)
                .is_some_and(|from| from.ends_with(&format!("/{}", target.remote_branch)))
        {
            branch.clone_into(&mut target.remote_branch);
        }
        Some(target)
    }

    /// What `branch` was made from, as its own log's oldest entry says.
    fn started_from(&self, dir: &Path, branch: &str) -> Option<String> {
        let name = format!("refs/heads/{branch}");
        let log = self
            .run(
                dir,
                ["log", "--walk-reflogs", "--format=%gs", name.as_str(), "--"],
            )
            .ok()?;
        String::from_utf8_lossy(&log)
            .lines()
            .last()?
            .strip_prefix("branch: Created from ")
            .map(str::to_owned)
    }

    /// `dir`'s remotes and its branches' upstreams, as configured.
    fn remotes(&self, dir: &Path) -> Remotes {
        // Exits 1 when nothing matches: no remote, no upstream.
        let config = self
            .run(
                dir,
                [
                    "config",
                    "-z",
                    "--get-regexp",
                    r"^(remote\..*\.url|branch\..*\.(remote|merge))$",
                ],
            )
            .unwrap_or_default();
        Remotes {
            entries: String::from_utf8_lossy(&config)
                .split('\0')
                .filter_map(|entry| entry.split_once('\n'))
                .map(|(key, value)| (key.to_owned(), value.to_owned()))
                .collect(),
        }
    }
}

/// The branches one line of a `HEAD` log names, the newer first: "checkout:
/// moving from A to B" and "Branch: renamed refs/heads/A to refs/heads/B".
/// What is not a branch's name (a commit, `HEAD~1`) is left out.
fn branches_in(line: &str) -> impl Iterator<Item = &str> {
    let pair = if let Some(moved) = line.strip_prefix("checkout: moving from ") {
        moved.split_once(" to ")
    } else if let Some(renamed) = line.strip_prefix("Branch: renamed ") {
        renamed.split_once(" to ").and_then(|(from, to)| {
            Some((
                from.strip_prefix("refs/heads/")?,
                to.strip_prefix("refs/heads/")?,
            ))
        })
    } else {
        None
    };
    pair.into_iter()
        .flat_map(|(from, to)| [to, from])
        .filter(|name| {
            let commit = name.len() >= 40 && name.bytes().all(|byte| byte.is_ascii_hexdigit());
            !commit && *name != "HEAD" && !name.contains(['~', '^', ':', '@', ' '])
        })
}

/// A repository's remotes and its branches' upstreams: the configuration's
/// `remote.*.url`, `branch.*.remote` and `branch.*.merge`.
struct Remotes {
    entries: Vec<(String, String)>,
}

impl Remotes {
    fn value(&self, key: &str) -> Option<&str> {
        self.entries
            .iter()
            .rev()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
    }

    /// Where `branch` is pushed: to its upstream, else to `origin` or the
    /// only remote under its own name.
    fn target(&self, branch: &str) -> Option<PushTarget> {
        let remotes: Vec<&str> = self
            .entries
            .iter()
            .filter_map(|(key, _)| key.strip_prefix("remote.")?.strip_suffix(".url"))
            .collect();
        let remote = match self.value(&format!("branch.{branch}.remote")) {
            Some(remote) => remote,
            None if remotes.contains(&"origin") => "origin",
            None => match remotes[..] {
                [only] => only,
                _ => return None,
            },
        };
        // None when it tracks a local branch (`.`), or a remote with no URL.
        let remote_url = self.value(&format!("remote.{remote}.url"))?;
        let remote_branch = self
            .value(&format!("branch.{branch}.merge"))
            .and_then(|merge| merge.strip_prefix("refs/heads/"))
            .filter(|name| !name.is_empty())
            .unwrap_or(branch);
        Some(PushTarget {
            branch: branch.to_owned(),
            remote_branch: remote_branch.to_owned(),
            remote_url: remote_url.to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::Checkout;

    fn repo(git: &Git) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path();
        git.run(work, ["init", "-q", "-b", "main"]).unwrap();
        git.run(work, ["config", "user.email", "test@example.com"])
            .unwrap();
        git.run(work, ["config", "user.name", "Test"]).unwrap();
        fs::write(work.join("README.md"), "hello").unwrap();
        git.run(work, ["add", "."]).unwrap();
        git.run(work, ["commit", "-q", "-m", "first"]).unwrap();
        dir
    }

    #[test]
    fn a_new_branch_goes_to_origin_under_its_own_name() {
        let git = Git::find().unwrap();
        let dir = repo(&git);
        let work = dir.path();
        git.run(
            work,
            [
                "remote",
                "add",
                "origin",
                "https://github.com/erykhad/oneiric.git",
            ],
        )
        .unwrap();
        git.run(work, ["switch", "-q", "-c", "oneiric/thread-7"])
            .unwrap();
        assert_eq!(
            git.push_target(work).unwrap(),
            Some(PushTarget {
                branch: "oneiric/thread-7".into(),
                remote_branch: "oneiric/thread-7".into(),
                remote_url: "https://github.com/erykhad/oneiric.git".into(),
            })
        );
    }

    #[test]
    fn a_tracked_branch_goes_where_its_upstream_is() {
        let git = Git::find().unwrap();
        let dir = repo(&git);
        let work = dir.path();
        let fork = dir.path().join("fork.git");
        git.run(
            work,
            ["init", "-q", "--bare", "-b", "main", fork.to_str().unwrap()],
        )
        .unwrap();
        git.run(
            work,
            [
                "remote",
                "add",
                "origin",
                "git@github.com:erykhad/oneiric.git",
            ],
        )
        .unwrap();
        git.run(work, ["remote", "add", "fork", fork.to_str().unwrap()])
            .unwrap();
        git.run(work, ["switch", "-q", "-c", "local-name"]).unwrap();
        git.run(work, ["push", "-q", "-u", "fork", "local-name:remote-name"])
            .unwrap();
        let target = git.push_target(work).unwrap().unwrap();
        assert_eq!(target.branch, "local-name");
        assert_eq!(target.remote_branch, "remote-name");
        assert_eq!(target.remote_url, fork.to_str().unwrap());
    }

    #[test]
    fn a_detached_head_or_no_remote_goes_nowhere() {
        let git = Git::find().unwrap();
        let dir = repo(&git);
        let work = dir.path();
        assert_eq!(git.push_target(work).unwrap(), None, "no remote");
        git.run(work, ["remote", "add", "origin", "https://github.com/o/n"])
            .unwrap();
        git.run(work, ["switch", "-q", "--detach"]).unwrap();
        assert_eq!(git.push_target(work).unwrap(), None, "detached");
    }

    /// `git switch -c topic origin/main` makes `main` its upstream, and
    /// `git push origin topic` leaves that so.
    #[test]
    fn a_branch_started_from_a_remote_one_goes_under_its_own_name() {
        let git = Git::find().unwrap();
        let dir = repo(&git);
        let work = dir.path();
        let remote = tempfile::tempdir().unwrap();
        let bare = remote.path().join("origin.git");
        let bare = bare.to_str().unwrap();
        git.run(work, ["init", "-q", "--bare", "-b", "main", bare])
            .unwrap();
        git.run(work, ["remote", "add", "origin", bare]).unwrap();
        git.run(work, ["push", "-q", "origin", "main"]).unwrap();
        git.run(work, ["switch", "-q", "-c", "topic", "origin/main"])
            .unwrap();
        git.run(work, ["push", "-q", "origin", "topic"]).unwrap();
        let target = git.push_target(work).unwrap().unwrap();
        assert_eq!(target.remote_branch, "topic");
        // Told where to go, it goes there.
        git.run(work, ["push", "-q", "-u", "origin", "topic:renamed"])
            .unwrap();
        let target = git.push_target(work).unwrap().unwrap();
        assert_eq!(target.remote_branch, "renamed");
    }

    /// A rebase that stops on a conflict detaches the head, but the branch
    /// is still the one worked on.
    #[test]
    fn a_branch_being_rebased_is_still_the_one_checked_out() {
        let git = Git::find().unwrap();
        let dir = repo(&git);
        let work = dir.path();
        git.run(work, ["remote", "add", "origin", "https://github.com/o/n"])
            .unwrap();
        let commit = |text: &str| {
            fs::write(work.join("README.md"), text).unwrap();
            git.run(work, ["commit", "-q", "-a", "-m", text]).unwrap();
        };
        git.run(work, ["switch", "-q", "-c", "topic"]).unwrap();
        commit("theirs");
        git.run(work, ["switch", "-q", "main"]).unwrap();
        commit("ours");
        git.run(work, ["switch", "-q", "topic"]).unwrap();
        assert!(git.run(work, ["rebase", "main"]).is_err(), "it conflicts");
        assert_eq!(
            git.push_target(work).unwrap().unwrap().remote_branch,
            "topic"
        );
        let targets = git.worktree_push_targets(work).unwrap();
        assert_eq!(targets.targets[0].branch, "topic");
        assert!(targets.current);
    }

    /// A worktree's own log tells its branches from the repository's
    /// others: made on one, renamed, switched to a second, never the main
    /// checkout's.
    #[test]
    fn a_worktrees_branches_are_those_it_has_had_checked_out() {
        let git = Git::find().unwrap();
        let dir = repo(&git);
        let work = dir.path();
        git.run(work, ["remote", "add", "origin", "https://github.com/o/n"])
            .unwrap();
        git.run(work, ["switch", "-q", "-c", "someone-elses"])
            .unwrap();
        let trees = tempfile::tempdir().unwrap();
        let tree = trees.path().join("thread-7");
        git.run(
            work,
            [
                "worktree",
                "add",
                "-q",
                "-b",
                "oneiric/thread-7",
                tree.to_str().unwrap(),
                "main",
            ],
        )
        .unwrap();
        let names = |targets: &WorktreeTargets| -> Vec<String> {
            targets
                .targets
                .iter()
                .map(|target| target.remote_branch.clone())
                .collect()
        };
        let targets = git.worktree_push_targets(&tree).unwrap();
        assert_eq!(names(&targets), ["oneiric/thread-7"]);
        assert!(targets.current);

        git.run(&tree, ["branch", "-m", "rate-limit"]).unwrap();
        git.run(&tree, ["switch", "-q", "-c", "rate-limit-reports"])
            .unwrap();
        let targets = git.worktree_push_targets(&tree).unwrap();
        assert_eq!(
            names(&targets),
            ["rate-limit-reports", "rate-limit", "oneiric/thread-7"]
        );
        assert!(targets.current);

        git.run(&tree, ["switch", "-q", "--detach"]).unwrap();
        let targets = git.worktree_push_targets(&tree).unwrap();
        assert_eq!(names(&targets)[0], "rate-limit-reports");
        assert!(!targets.current, "detached: none is checked out");
    }

    /// However a thread's worktree was started, it works on the branch it
    /// was given, and never on the one that branch started from.
    #[test]
    fn a_started_worktree_works_on_its_own_branch_and_not_its_base() {
        let git = Git::find().unwrap();
        let upstream = repo(&git);
        git.run(upstream.path(), ["branch", "rate-limit"]).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().join("work");
        let from = upstream.path().to_str().unwrap();
        git.run(dir.path(), ["clone", "-q", from, work.to_str().unwrap()])
            .unwrap();
        for (tree, checkout, branch) in [
            (
                "new",
                Checkout::NewBranch {
                    branch: "oneiric/thread-7",
                    from: "origin/main",
                },
                "oneiric/thread-7",
            ),
            // A pull request's head, which only `origin` has.
            (
                "existing",
                Checkout::Existing {
                    branch: "rate-limit",
                },
                "rate-limit",
            ),
        ] {
            let tree = dir.path().join(tree);
            git.add_worktree(&work, &tree, checkout).unwrap();
            let found = git.worktree_push_targets(&tree).unwrap();
            let names: Vec<&str> = found
                .targets
                .iter()
                .map(|target| target.remote_branch.as_str())
                .collect();
            assert_eq!(names, [branch]);
            assert!(found.current);
        }
    }

    #[test]
    fn a_head_logs_lines_name_branches_and_nothing_else() {
        let named = |line| branches_in(line).collect::<Vec<_>>();
        assert_eq!(named("checkout: moving from main to a/b"), ["a/b", "main"]);
        assert_eq!(
            named("Branch: renamed refs/heads/old to refs/heads/new"),
            ["new", "old"]
        );
        assert_eq!(
            named("checkout: moving from 1b8ae58cf58f7997f78e8d61e3b7a1743c33a2b4 to topic"),
            ["topic"]
        );
        assert_eq!(named("checkout: moving from topic to HEAD~1"), ["topic"]);
        assert!(named("commit: moving from a to b").is_empty());
    }

    #[test]
    fn a_folder_in_no_repository_is_an_error() {
        let git = Git::find().unwrap();
        let dir = tempfile::tempdir().unwrap();
        assert!(git.push_target(dir.path()).is_err());
    }
}
