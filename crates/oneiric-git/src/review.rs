//! The change a review looks at, fixed as two git objects.
//!
//! A review reads while its thread goes on working, so [`Git::review_range`]
//! resolves what it was asked for (what is uncommitted, everything since a
//! base branch, one commit, one turn) to two object ids once: whatever then
//! happens to the working tree, the index or the branches, `git diff <from>
//! <to>` stays the same change. What is in the working tree is written as a
//! tree the way a turn snapshot is (ADR 0018): through a scratch index,
//! untracked files too, ignored ones not, only under the thread's folder,
//! the user's index and branches left alone.
//!
//! Both objects are pinned under refs of the thread's own
//! (`refs/oneiric/threads/<id>/reviews/<object>`), the commits too: once
//! amended away or reset, a commit is garbage to git. [`Git::drop_snapshots`]
//! deletes them with the thread's turn snapshots.

use std::path::Path;

use crate::{FileChanges, Git, GitError, TurnPoint, turn_ref};

/// What a review is asked to look at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewOf<'a> {
    /// What the working tree has that the last commit does not.
    Uncommitted,
    /// Everything since the checked-out branch left `branch` (a local
    /// branch, or a remote one as `origin/main`), up to the working tree.
    Base { branch: &'a str },
    /// What one commit changed, against its first parent. `sha` is its
    /// hash, whole or abbreviated; no other name for a commit is taken.
    Commit { sha: &'a str },
    /// What one turn of the thread changed, by its snapshots.
    Turn { turn: u64 },
}

/// A change that no longer moves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewRange {
    /// The full ids of two objects, each a commit or a tree: `git diff
    /// <from> <to>` is the change, now and later.
    pub from: String,
    pub to: String,
    /// The files that differ between them; never empty.
    pub changes: FileChanges,
}

/// Why there is no change to review.
#[derive(Debug, thiserror::Error)]
pub enum ReviewError {
    #[error("There is no branch {0:?}.")]
    UnknownBranch(String),
    #[error("There is no commit {0:?}.")]
    UnknownCommit(String),
    /// A turn from before turns were snapshotted, one still running, or
    /// one whose snapshot failed.
    #[error("What turn {0} changed was not recorded.")]
    NoSnapshots(u64),
    #[error("The checked-out branch has no commit in common with {0:?}.")]
    Unrelated(String),
    #[error("There is nothing to review.")]
    Empty,
    /// Git itself failed, or the folder is in no repository.
    #[error(transparent)]
    Git(#[from] GitError),
}

impl Git {
    /// Fix the change `what` names in `dir`, the working folder of thread
    /// `thread`, and keep it until the thread's snapshots are dropped.
    pub fn review_range(
        &self,
        dir: &Path,
        thread: u64,
        what: ReviewOf<'_>,
    ) -> Result<ReviewRange, ReviewError> {
        let (from, to) = match what {
            ReviewOf::Uncommitted => {
                let from = match self.resolve(dir, "HEAD")? {
                    Some(head) => head,
                    None => self.empty_tree(dir)?,
                };
                (from, self.working_tree(dir)?)
            }
            ReviewOf::Base { branch } => {
                let Some(base) = self.branch_tip(dir, branch)? else {
                    return Err(ReviewError::UnknownBranch(branch.to_owned()));
                };
                let Some(from) = self.merge_base(dir, &base)? else {
                    return Err(ReviewError::Unrelated(branch.to_owned()));
                };
                (from, self.working_tree(dir)?)
            }
            ReviewOf::Commit { sha } => {
                let Some(to) = self.commit_named(dir, sha)? else {
                    return Err(ReviewError::UnknownCommit(sha.to_owned()));
                };
                let from = match self.resolve(dir, &format!("{to}^1"))? {
                    Some(parent) => parent,
                    None => self.empty_tree(dir)?,
                };
                (from, to)
            }
            ReviewOf::Turn { turn } => {
                let snapshot = |point| self.resolve(dir, &turn_ref(thread, turn, point));
                let (Some(from), Some(to)) =
                    (snapshot(TurnPoint::Start)?, snapshot(TurnPoint::End)?)
                else {
                    return Err(ReviewError::NoSnapshots(turn));
                };
                (from, to)
            }
        };
        let changes = self.tree_changes(dir, &[&from, &to])?;
        if changes.files.is_empty() {
            return Err(ReviewError::Empty);
        }
        self.pin(dir, thread, [&from, &to])?;
        Ok(ReviewRange { from, to, changes })
    }

    /// The id of the object `name` names, if there is one. `name` is never
    /// a client's own words: git reads a whole language in it.
    fn resolve(&self, dir: &Path, name: &str) -> Result<Option<String>, GitError> {
        // Git exits 1, saying nothing, when it names nothing.
        let args = ["rev-parse", "--verify", "--quiet", name];
        let out = self.run_with(dir, args, &[], None, &[0, 1])?;
        Ok(first_line(&out))
    }

    /// The commit the branch `branch` is at: a local one, else a remote's
    /// (`origin/main`). Git lists the refs under these names, and only one
    /// named exactly so is taken, so nothing in `branch` is an option, a
    /// pattern or an expression.
    fn branch_tip(&self, dir: &Path, branch: &str) -> Result<Option<String>, GitError> {
        let names = ["refs/heads/", "refs/remotes/"].map(|kind| format!("{kind}{branch}"));
        let [local, remote] = &names;
        let out = self.run(
            dir,
            [
                "for-each-ref",
                "--format=%(objectname) %(refname)",
                local,
                remote,
            ],
        )?;
        let listed = String::from_utf8_lossy(&out);
        Ok(names.iter().find_map(|name| {
            listed
                .lines()
                .filter_map(|line| line.split_once(' '))
                .find(|(_, refname)| refname == name)
                .map(|(id, _)| id.to_owned())
        }))
    }

    /// The commit whose hash is or starts with `sha`. Only hex digits reach
    /// git, so `sha` is no option or expression; and a branch git would
    /// take before an abbreviated hash is not mistaken for the commit.
    fn commit_named(&self, dir: &Path, sha: &str) -> Result<Option<String>, GitError> {
        let sha = sha.to_ascii_lowercase();
        if !sha.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Ok(None);
        }
        let id = self.resolve(dir, &format!("{sha}^{{commit}}"))?;
        Ok(id.filter(|id| id.starts_with(&sha)))
    }

    /// Where the checked-out branch and the commit `base` parted; `None`
    /// with no commit in common, or none on the branch yet.
    fn merge_base(&self, dir: &Path, base: &str) -> Result<Option<String>, GitError> {
        let Some(head) = self.resolve(dir, "HEAD")? else {
            return Ok(None);
        };
        // Git exits 1 when there is none.
        let out = self.run_with(dir, ["merge-base", base, &head], &[], None, &[0, 1])?;
        Ok(first_line(&out))
    }

    /// The tree with nothing in it, written so that a ref can keep it.
    fn empty_tree(&self, dir: &Path) -> Result<String, GitError> {
        let args = ["hash-object", "-t", "tree", "-w", "--stdin"];
        let out = self.run_with(dir, args, &[], Some(b""), &[0])?;
        Ok(String::from_utf8_lossy(&out).trim().to_owned())
    }

    /// Keep `objects` from git's garbage collection until thread `thread`'s
    /// snapshots are dropped. A ref is named by its object, so two reviews
    /// of the same change share it.
    fn pin(&self, dir: &Path, thread: u64, objects: [&str; 2]) -> Result<(), GitError> {
        let updates: String = objects
            .iter()
            .map(|id| format!("update refs/oneiric/threads/{thread}/reviews/{id} {id}\n"))
            .collect();
        self.run_with(
            dir,
            ["update-ref", "--stdin"],
            &[],
            Some(updates.as_bytes()),
            &[0],
        )
        .map(drop)
    }
}

/// The first line of what git printed, if it printed anything.
fn first_line(out: &[u8]) -> Option<String> {
    String::from_utf8_lossy(out)
        .lines()
        .next()
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::{ChangeKind, Checkout};

    fn git() -> Git {
        Git::find().unwrap()
    }

    /// Run git in `dir` and return what it printed.
    fn run(dir: &Path, args: &[&str]) -> String {
        String::from_utf8(git().run(dir, args).unwrap())
            .unwrap()
            .trim()
            .to_owned()
    }

    /// A repository on `main` with no commit yet; `*.log` is ignored.
    fn empty_repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        run(root, &["init", "-q", "-b", "main"]);
        run(root, &["config", "user.email", "test@example.com"]);
        run(root, &["config", "user.name", "Test"]);
        run(root, &["config", "core.autocrlf", "false"]);
        fs::write(root.join(".git/info/exclude"), "*.log\n").unwrap();
        dir
    }

    /// [`empty_repo`] with one commit, `a.txt` and `b.txt` in it.
    fn repo() -> tempfile::TempDir {
        let dir = empty_repo();
        fs::write(dir.path().join("b.txt"), "b\n").unwrap();
        commit(dir.path(), "a.txt", "one\n", "first");
        dir
    }

    /// Write `file` and commit everything; the commit's id.
    fn commit(root: &Path, file: &str, text: &str, subject: &str) -> String {
        fs::write(root.join(file), text).unwrap();
        run(root, &["add", "."]);
        run(root, &["commit", "-q", "-m", subject]);
        run(root, &["rev-parse", "HEAD"])
    }

    fn paths(range: &ReviewRange) -> Vec<(&str, ChangeKind)> {
        range
            .changes
            .files
            .iter()
            .map(|file| (file.path.as_str(), file.kind))
            .collect()
    }

    /// The change as a reviewer reads it.
    fn diff(dir: &Path, range: &ReviewRange) -> String {
        run(dir, &["diff", &range.from, &range.to])
    }

    /// Forget every object nothing but a ref keeps.
    fn collect_garbage(root: &Path) {
        run(root, &["reflog", "expire", "--expire=now", "--all"]);
        run(root, &["gc", "-q", "--prune=now"]);
    }

    fn review_refs(root: &Path) -> String {
        run(root, &["for-each-ref", "refs/oneiric/"])
    }

    fn uncommitted(dir: &Path) -> Result<ReviewRange, ReviewError> {
        git().review_range(dir, 7, ReviewOf::Uncommitted)
    }

    fn since(dir: &Path, branch: &str) -> Result<ReviewRange, ReviewError> {
        git().review_range(dir, 7, ReviewOf::Base { branch })
    }

    fn of_commit(dir: &Path, sha: &str) -> Result<ReviewRange, ReviewError> {
        git().review_range(dir, 7, ReviewOf::Commit { sha })
    }

    fn of_turn(dir: &Path, turn: u64) -> Result<ReviewRange, ReviewError> {
        git().review_range(dir, 7, ReviewOf::Turn { turn })
    }

    #[test]
    fn what_is_uncommitted_is_staged_unstaged_and_untracked_files() {
        let repo = repo();
        let root = repo.path();
        fs::write(root.join("a.txt"), "one\ntwo\n").unwrap();
        fs::write(root.join("staged.txt"), "staged\n").unwrap();
        run(root, &["add", "staged.txt"]);
        fs::write(root.join("new.txt"), "new\n").unwrap();
        fs::write(root.join("debug.log"), "ignored\n").unwrap();
        fs::remove_file(root.join("b.txt")).unwrap();

        let range = uncommitted(root).unwrap();
        assert_eq!(range.from, run(root, &["rev-parse", "HEAD"]));
        assert_eq!(
            paths(&range),
            [
                ("a.txt", ChangeKind::Modified),
                ("b.txt", ChangeKind::Deleted),
                ("new.txt", ChangeKind::Added),
                ("staged.txt", ChangeKind::Added),
            ]
        );
        assert!(diff(root, &range).contains("+two"));
    }

    #[test]
    fn the_users_index_files_and_branches_are_left_alone() {
        let repo = repo();
        let root = repo.path();
        fs::write(root.join("a.txt"), "staged\n").unwrap();
        run(root, &["add", "a.txt"]);
        fs::write(root.join("a.txt"), "then changed\n").unwrap();
        fs::write(root.join("new.txt"), "new\n").unwrap();
        let state = || {
            (
                fs::read(root.join(".git/index")).unwrap(),
                fs::read_to_string(root.join(".git/HEAD")).unwrap(),
                run(root, &["for-each-ref", "refs/heads", "refs/tags"]),
                fs::read_to_string(root.join("a.txt")).unwrap(),
            )
        };
        let before = state();
        uncommitted(root).unwrap();
        since(root, "main").unwrap();
        of_commit(root, &run(root, &["rev-parse", "HEAD"])).unwrap();
        assert!(before == state(), "something of the user's changed");
        assert_eq!(
            run(root, &["status", "--porcelain"]),
            "MM a.txt\n?? new.txt"
        );
    }

    /// The parent goes on: it edits, stages, commits and amends away the
    /// commit the review started from, and git collects its garbage.
    #[test]
    fn a_range_stays_as_it_was_when_everything_moves_on() {
        let repo = repo();
        let root = repo.path();
        let second = commit(root, "a.txt", "two\n", "second");
        fs::write(root.join("a.txt"), "three\n").unwrap();
        fs::write(root.join("new.txt"), "new\n").unwrap();
        let range = uncommitted(root).unwrap();
        let before = diff(root, &range);

        fs::write(root.join("a.txt"), "four\n").unwrap();
        fs::remove_file(root.join("new.txt")).unwrap();
        run(root, &["commit", "-q", "-a", "--amend", "-m", "amended"]);
        collect_garbage(root);

        assert_eq!(range.from, second);
        assert_eq!(diff(root, &range), before);
        assert!(before.contains("+three"), "{before}");
        assert_eq!(
            run(root, &["show", &format!("{}:new.txt", range.to)]),
            "new",
            "a file can be read as the change has it"
        );
    }

    #[test]
    fn before_the_first_commit_every_file_is_the_change() {
        let repo = empty_repo();
        let root = repo.path();
        fs::write(root.join("a.txt"), "one\n").unwrap();
        fs::write(root.join("debug.log"), "ignored\n").unwrap();
        let range = uncommitted(root).unwrap();
        assert_eq!(paths(&range), [("a.txt", ChangeKind::Added)]);
        let before = diff(root, &range);

        commit(root, "a.txt", "changed\n", "first");
        collect_garbage(root);
        assert_eq!(diff(root, &range), before);
        assert!(before.contains("+one"), "{before}");
    }

    /// What the base did since the branch left it is no part of the change.
    #[test]
    fn since_a_base_is_the_branchs_commits_and_what_is_uncommitted() {
        let repo = repo();
        let root = repo.path();
        let left_at = run(root, &["rev-parse", "HEAD"]);
        run(root, &["switch", "-q", "-c", "feature"]);
        commit(root, "a.txt", "on the branch\n", "on the branch");
        run(root, &["switch", "-q", "main"]);
        commit(root, "main.txt", "main\n", "on main");
        run(root, &["update-ref", "refs/remotes/origin/main", "main"]);
        run(root, &["switch", "-q", "feature"]);
        fs::write(root.join("wip.txt"), "wip\n").unwrap();

        let range = since(root, "main").unwrap();
        assert_eq!(range.from, left_at);
        assert_eq!(
            paths(&range),
            [
                ("a.txt", ChangeKind::Modified),
                ("wip.txt", ChangeKind::Added),
            ]
        );
        assert_eq!(since(root, "origin/main").unwrap(), range);

        let before = diff(root, &range);
        run(root, &["reset", "-q", "--hard", "main"]);
        collect_garbage(root);
        assert_eq!(diff(root, &range), before);
    }

    #[test]
    fn a_commit_is_against_its_parent_and_not_the_working_tree() {
        let repo = repo();
        let root = repo.path();
        let first = run(root, &["rev-parse", "HEAD"]);
        let second = commit(root, "a.txt", "two\n", "second");
        fs::write(root.join("wip.txt"), "wip\n").unwrap();

        let range = of_commit(root, &second[..8]).unwrap();
        assert_eq!((&range.from, &range.to), (&first, &second));
        assert_eq!(paths(&range), [("a.txt", ChangeKind::Modified)]);

        let before = diff(root, &range);
        run(root, &["reset", "-q", "--hard", &first]);
        collect_garbage(root);
        assert_eq!(diff(root, &range), before, "though no branch has it");
    }

    #[test]
    fn a_first_commit_adds_everything_in_it() {
        let repo = repo();
        let root = repo.path();
        let first = run(root, &["rev-parse", "HEAD"]);
        let range = of_commit(root, &first).unwrap();
        assert_eq!(
            paths(&range),
            [("a.txt", ChangeKind::Added), ("b.txt", ChangeKind::Added)]
        );
        let before = diff(root, &range);
        collect_garbage(root);
        assert_eq!(diff(root, &range), before);
    }

    #[test]
    fn a_merge_commit_is_what_it_brought_in() {
        let repo = repo();
        let root = repo.path();
        run(root, &["switch", "-q", "-c", "side"]);
        commit(root, "side.txt", "side\n", "on the side");
        run(root, &["switch", "-q", "main"]);
        let main = commit(root, "main.txt", "main\n", "on main");
        run(root, &["merge", "-q", "--no-edit", "side"]);
        let merge = run(root, &["rev-parse", "HEAD"]);
        let range = of_commit(root, &merge).unwrap();
        assert_eq!((&range.from, &range.to), (&main, &merge));
        assert_eq!(paths(&range), [("side.txt", ChangeKind::Added)]);
    }

    #[test]
    fn a_turn_is_its_two_snapshots() {
        let repo = repo();
        let root = repo.path();
        fs::write(root.join("before.txt"), "already here\n").unwrap();
        git()
            .snapshot(root, &turn_ref(7, 3, TurnPoint::Start))
            .unwrap();
        fs::write(root.join("new.txt"), "new\n").unwrap();
        git()
            .snapshot(root, &turn_ref(7, 3, TurnPoint::End))
            .unwrap();
        fs::write(root.join("after.txt"), "a later turn's\n").unwrap();

        let range = of_turn(root, 3).unwrap();
        assert_eq!(paths(&range), [("new.txt", ChangeKind::Added)]);
        let before = diff(root, &range);
        collect_garbage(root);
        assert_eq!(diff(root, &range), before);
    }

    #[test]
    fn a_linked_worktree_has_its_own_change() {
        let repo = repo();
        let root = repo.path();
        let elsewhere = tempfile::tempdir().unwrap();
        let worktree = elsewhere.path().join("wt");
        let checkout = Checkout::NewBranch {
            branch: "thread-7",
            from: "HEAD",
        };
        git().add_worktree(root, &worktree, checkout).unwrap();
        fs::write(root.join("a.txt"), "the main checkout's\n").unwrap();
        commit(&worktree, "a.txt", "the worktree's\n", "in the worktree");
        fs::write(worktree.join("new.txt"), "new\n").unwrap();

        let range = uncommitted(&worktree).unwrap();
        assert_eq!(paths(&range), [("new.txt", ChangeKind::Added)]);
        let base = since(&worktree, "main").unwrap();
        assert_eq!(
            paths(&base),
            [
                ("a.txt", ChangeKind::Modified),
                ("new.txt", ChangeKind::Added),
            ]
        );
        let before = (diff(&worktree, &range), diff(&worktree, &base));

        git().remove_worktree(root, &worktree).unwrap();
        git().delete_branch(root, "thread-7").unwrap();
        collect_garbage(root);
        assert_eq!((diff(root, &range), diff(root, &base)), before);
    }

    /// Several reviews of a thread may look at the same change; dropping
    /// the thread's snapshots drops what they pinned, and only that.
    #[test]
    fn what_a_review_pinned_goes_with_the_threads_snapshots() {
        let repo = repo();
        let root = repo.path();
        fs::write(root.join("a.txt"), "two\n").unwrap();
        let range = uncommitted(root).unwrap();
        assert_eq!(uncommitted(root).unwrap(), range);
        git().review_range(root, 8, ReviewOf::Uncommitted).unwrap();
        assert!(git().snapshotted_turns(root, 7).unwrap().is_empty());
        for object in [&range.from, &range.to] {
            let name = format!("refs/oneiric/threads/7/reviews/{object}");
            assert_eq!(&run(root, &["rev-parse", &name]), object);
        }

        git().drop_snapshots(root, 7).unwrap();
        let left = review_refs(root);
        assert!(!left.contains("/threads/7/"), "{left}");
        assert!(left.contains("/threads/8/"), "{left}");
    }

    #[test]
    fn a_branch_that_does_not_exist_is_unknown() {
        let repo = repo();
        let root = repo.path();
        fs::write(root.join("a.txt"), "two\n").unwrap();
        run(root, &["tag", "v1"]);
        // Only a branch's own name: no tag, hash, expression or pattern,
        // and nothing git could take for an option.
        for name in [
            "gone",
            "",
            "v1",
            "HEAD",
            "^main",
            "main~0",
            "main@{99}",
            "main..main",
            "mai*",
            "main\n",
            "refs/heads/main",
            "--output=pwned",
            "--all",
        ] {
            let refused = since(root, name).unwrap_err();
            assert!(
                matches!(&refused, ReviewError::UnknownBranch(said) if said == name),
                "{name:?}: {refused:?}"
            );
        }
        assert!(!root.join("pwned").exists());
        assert_eq!(review_refs(root), "", "a refusal pins nothing");
    }

    #[test]
    fn a_commit_that_does_not_exist_is_unknown() {
        let repo = repo();
        let root = repo.path();
        let blob = run(root, &["rev-parse", "HEAD:a.txt"]);
        // A branch git would prefer over the abbreviated hash.
        let second = commit(root, "a.txt", "two\n", "second");
        run(root, &["branch", &second[..8], "HEAD~1"]);
        for name in [
            "1111111111111111111111111111111111111111",
            "1111111",
            "",
            "main",
            "HEAD",
            "^main",
            "main..main",
            "main@{99}",
            ":/first",
            "--output=pwned",
            "--all",
            &blob,
            &second[..8],
        ] {
            let refused = of_commit(root, name).unwrap_err();
            assert!(
                matches!(&refused, ReviewError::UnknownCommit(said) if said == name),
                "{name:?}: {refused:?}"
            );
        }
        assert!(of_commit(root, &second.to_uppercase()).is_ok());
        assert!(!root.join("pwned").exists());
    }

    #[test]
    fn a_turn_without_both_snapshots_has_none_to_review() {
        let repo = repo();
        let root = repo.path();
        assert!(matches!(of_turn(root, 1), Err(ReviewError::NoSnapshots(1))));
        // One that still runs.
        git()
            .snapshot(root, &turn_ref(7, 2, TurnPoint::Start))
            .unwrap();
        assert!(matches!(of_turn(root, 2), Err(ReviewError::NoSnapshots(2))));
    }

    #[test]
    fn a_base_with_no_commit_in_common_is_told_apart() {
        let repo = repo();
        let root = repo.path();
        run(root, &["switch", "-q", "--orphan", "fresh"]);
        fs::write(root.join("a.txt"), "anew\n").unwrap();
        let refused = || since(root, "main").unwrap_err();
        let before_its_first_commit = refused();
        commit(root, "a.txt", "anew\n", "unrelated");
        for refused in [before_its_first_commit, refused()] {
            assert!(
                matches!(&refused, ReviewError::Unrelated(branch) if branch == "main"),
                "{refused:?}"
            );
        }
    }

    #[test]
    fn a_change_of_nothing_is_empty() {
        let repo = repo();
        let root = repo.path();
        fs::write(root.join("debug.log"), "ignored\n").unwrap();
        run(root, &["commit", "-q", "--allow-empty", "-m", "nothing"]);
        let nothing = run(root, &["rev-parse", "HEAD"]);
        for point in [TurnPoint::Start, TurnPoint::End] {
            git().snapshot(root, &turn_ref(9, 1, point)).unwrap();
        }
        let turn = git().review_range(root, 9, ReviewOf::Turn { turn: 1 });
        for refused in [
            uncommitted(root),
            since(root, "main"),
            of_commit(root, &nothing),
            turn,
            uncommitted(empty_repo().path()),
        ] {
            assert!(matches!(refused, Err(ReviewError::Empty)), "{refused:?}");
        }
        assert!(!review_refs(root).contains("/reviews/"));
    }

    #[test]
    fn a_folder_in_no_repository_is_gits_failure() {
        let plain = tempfile::tempdir().unwrap();
        let dir = plain.path();
        for refused in [
            uncommitted(dir),
            since(dir, "main"),
            of_commit(dir, "1111111"),
            of_turn(dir, 1),
        ] {
            assert!(
                matches!(&refused, Err(ReviewError::Git(GitError::Failed(said)))
                    if said.contains("not a git repository")),
                "{refused:?}"
            );
        }
    }

    /// A project in a folder of a larger repository: what is outside the
    /// folder is not put into git's objects.
    #[test]
    fn untracked_files_outside_the_threads_folder_are_left_out() {
        let repo = repo();
        let root = repo.path();
        let project = root.join("project");
        fs::create_dir(&project).unwrap();
        fs::write(project.join("main.rs"), "fn main() {}\n").unwrap();
        fs::write(root.join("private.txt"), "not the project's\n").unwrap();
        assert_eq!(
            paths(&uncommitted(&project).unwrap()),
            [("project/main.rs", ChangeKind::Added)]
        );
    }
}
