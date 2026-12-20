//! A branch against the repository's default branch, for its pull request
//! (ADR 0019): what it would hold, to draft a title and description
//! ([`Git::branch_to_describe`]), and bringing it here once GitHub has
//! rewritten it on the remote ([`Git::pull_rewritten`]).

use std::path::Path;

use crate::{Git, GitError, cut_at_line};

/// What a branch's pull request would hold: its commits since it left
/// the base branch, and its changes against that point, uncommitted ones
/// included (they are committed before the pull request opens).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchChanges {
    /// The branch it is compared with, as named on the remote (`main`).
    pub base: String,
    /// The branch's own commits' messages, oldest first.
    pub commits: Vec<String>,
    /// `git diff --stat` against where it left the base, never cut.
    pub stat: String,
    /// The same changes as a unified diff, maybe cut.
    pub diff: String,
    /// Whether `diff` was cut to fit the limit.
    pub truncated: bool,
    /// Untracked files that are not ignored.
    pub untracked: Vec<String>,
}

impl BranchChanges {
    /// Whether the branch holds nothing the base does not.
    pub fn is_empty(&self) -> bool {
        self.commits.is_empty() && self.diff.trim().is_empty() && self.untracked.is_empty()
    }
}

/// How many of a branch's commits a description is drafted from; a
/// longer branch is described by its newest.
const COMMITS_DESCRIBED: &str = "50";

impl Git {
    /// The repository's default branch: what `origin/HEAD` names, else
    /// `main` or `master` if there is one.
    pub fn default_branch(&self, dir: &Path) -> Option<String> {
        self.default_branch_of(dir)
    }

    /// What the branch checked out in `dir` holds against `base` (the
    /// remote's copy, `origin/<base>`, when there is one, as the pull
    /// request will be compared with it; else the local branch): its
    /// commits since they parted and the changes since then, the
    /// uncommitted ones and untracked files' names included. The diff is
    /// cut after the last whole line within `limit` bytes.
    pub fn branch_to_describe(
        &self,
        dir: &Path,
        base: &str,
        limit: usize,
    ) -> Result<BranchChanges, GitError> {
        let remote_base = format!("refs/remotes/origin/{base}");
        let base_ref = if self
            .run(dir, ["rev-parse", "--verify", "--quiet", &remote_base])
            .is_ok()
        {
            remote_base
        } else {
            base.to_owned()
        };
        let out = self.run(dir, ["merge-base", &base_ref, "HEAD"])?;
        let parted = String::from_utf8_lossy(&out).trim().to_owned();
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
        let stat = diff(&["--stat=200", &parted])?;
        let full = diff(&[&parted])?;
        let log = self.run(
            dir,
            [
                "log",
                "--reverse",
                "-n",
                COMMITS_DESCRIBED,
                "--format=%B%x00",
                &format!("{parted}..HEAD"),
            ],
        )?;
        let commits = String::from_utf8_lossy(&log)
            .split('\0')
            .map(str::trim)
            .filter(|message| !message.is_empty())
            .map(str::to_owned)
            .collect();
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
        let (diff, truncated) = cut_at_line(full, limit);
        Ok(BranchChanges {
            base: base.to_owned(),
            commits,
            stat,
            diff,
            truncated,
            untracked,
        })
    }

    /// The commit the checked-out branch's upstream is at, as last
    /// fetched; `None` with no upstream.
    pub fn upstream_head(&self, dir: &Path) -> Option<String> {
        self.run(dir, ["rev-parse", "--verify", "--quiet", "@{upstream}"])
            .ok()
            .map(|out| String::from_utf8_lossy(&out).trim().to_owned())
    }

    /// Fetch the checked-out branch's upstream, and return the commit it
    /// is at now.
    pub fn fetch_upstream(&self, dir: &Path) -> Result<String, GitError> {
        let branch = self.current_branch(dir)?;
        let out = self.run(dir, ["config", "--get", &format!("branch.{branch}.remote")])?;
        let remote = String::from_utf8_lossy(&out).trim().to_owned();
        self.run(dir, ["fetch", "--quiet", &remote])?;
        self.upstream_head(dir)
            .ok_or_else(|| GitError::Failed(format!("{branch} has no upstream to fetch.")))
    }

    /// Bring the checked-out branch to its upstream after GitHub rewrote
    /// it (rebased it onto its base, or merged the base in), and return
    /// how many commits came: `git pull --rebase --autostash`. The
    /// branch's old commits, which the rewrite replaced, are dropped (git
    /// finds them by the upstream's reflog); commits made here since the
    /// last push go on top, and uncommitted changes are set aside and put
    /// back. A conflict stops it, as git says.
    pub fn pull_rewritten(&self, dir: &Path) -> Result<u64, GitError> {
        let out = self.run(dir, ["rev-list", "--count", "HEAD..@{upstream}"])?;
        let commits = String::from_utf8_lossy(&out).trim().parse().unwrap_or(0);
        self.run(dir, ["pull", "--quiet", "--rebase", "--autostash"])?;
        Ok(commits)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn git_in(git: &Git, dir: &Path, args: &[&str]) -> String {
        String::from_utf8(git.run(dir, args).unwrap()).unwrap()
    }

    /// A repository on `main` with one commit, pushed to a bare `origin`
    /// beside it.
    fn repo_with_origin() -> (tempfile::TempDir, Git) {
        let dir = tempfile::tempdir().unwrap();
        let git = Git::find().unwrap();
        let work = dir.path().join("work");
        fs::create_dir_all(&work).unwrap();
        git_in(
            &git,
            dir.path(),
            &["init", "-q", "--bare", "-b", "main", "origin.git"],
        );
        git_in(&git, &work, &["init", "-q", "-b", "main"]);
        git_in(&git, &work, &["config", "user.email", "test@example.com"]);
        git_in(&git, &work, &["config", "user.name", "Test"]);
        fs::write(work.join("README.md"), "hello\n").unwrap();
        git_in(&git, &work, &["add", "."]);
        git_in(&git, &work, &["commit", "-q", "-m", "first"]);
        let origin = dir.path().join("origin.git");
        git_in(
            &git,
            &work,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        git_in(&git, &work, &["push", "-q", "-u", "origin", "main"]);
        (dir, git)
    }

    #[test]
    fn a_branch_is_described_by_its_commits_and_its_changes_since_it_left_the_base() {
        let (dir, git) = repo_with_origin();
        let work = dir.path().join("work");
        git_in(&git, &work, &["switch", "-q", "-c", "eng-412"]);
        fs::write(work.join("limit.rs"), "fn limit() {}\n").unwrap();
        git_in(&git, &work, &["add", "."]);
        git_in(
            &git,
            &work,
            &["commit", "-q", "-m", "Add a limiter\n\nTen a minute."],
        );
        fs::write(work.join("README.md"), "hello\nlimits\n").unwrap();
        fs::write(work.join("notes.md"), "new\n").unwrap();
        let changes = git.branch_to_describe(&work, "main", 100_000).unwrap();
        assert_eq!(changes.base, "main");
        assert_eq!(changes.commits, ["Add a limiter\n\nTen a minute."]);
        assert!(changes.stat.contains("limit.rs"), "{}", changes.stat);
        assert!(changes.diff.contains("+limits"), "uncommitted changes too");
        assert_eq!(changes.untracked, ["notes.md"]);
        assert!(!changes.truncated);
        assert!(!changes.is_empty());
        assert_eq!(git.default_branch(&work).as_deref(), Some("main"));
    }

    #[test]
    fn a_branch_with_nothing_of_its_own_is_empty() {
        let (dir, git) = repo_with_origin();
        let work = dir.path().join("work");
        git_in(&git, &work, &["switch", "-q", "-c", "eng-413"]);
        assert!(
            git.branch_to_describe(&work, "main", 100_000)
                .unwrap()
                .is_empty()
        );
    }

    /// GitHub rebased the pushed branch onto a newer `main`: pulling
    /// drops the old commits and keeps uncommitted work.
    #[test]
    fn a_branch_github_rebased_is_pulled_over_its_old_commits() {
        let (dir, git) = repo_with_origin();
        let work = dir.path().join("work");
        git_in(&git, &work, &["switch", "-q", "-c", "eng-412"]);
        fs::write(work.join("limit.rs"), "fn limit() {}\n").unwrap();
        git_in(&git, &work, &["add", "."]);
        git_in(&git, &work, &["commit", "-q", "-m", "Add a limiter"]);
        git_in(&git, &work, &["push", "-q", "-u", "origin", "eng-412"]);
        let before = git.upstream_head(&work).unwrap();
        // Elsewhere: main moves on, and the branch is rebased onto it and
        // force-pushed, as GitHub's update does.
        let other = dir.path().join("other");
        git_in(
            &git,
            dir.path(),
            &[
                "clone",
                "-q",
                dir.path().join("origin.git").to_str().unwrap(),
                "other",
            ],
        );
        git_in(&git, &other, &["config", "user.email", "o@example.com"]);
        git_in(&git, &other, &["config", "user.name", "Other"]);
        fs::write(other.join("main.rs"), "fn main() {}\n").unwrap();
        git_in(&git, &other, &["add", "."]);
        git_in(&git, &other, &["commit", "-q", "-m", "Main moves on"]);
        git_in(&git, &other, &["push", "-q", "origin", "main"]);
        git_in(&git, &other, &["switch", "-q", "eng-412"]);
        git_in(&git, &other, &["rebase", "-q", "main"]);
        git_in(
            &git,
            &other,
            &["push", "-q", "--force", "origin", "eng-412"],
        );
        // Here: uncommitted work, then the pull.
        fs::write(work.join("README.md"), "hello\nwip\n").unwrap();
        let after = git.fetch_upstream(&work).unwrap();
        assert_ne!(after, before);
        assert_eq!(git.pull_rewritten(&work).unwrap(), 2);
        let log = git_in(&git, &work, &["log", "--format=%s"]);
        assert_eq!(
            log.lines().collect::<Vec<_>>(),
            ["Add a limiter", "Main moves on", "first"]
        );
        assert_eq!(
            // The user's autocrlf may have written it back with CRLF.
            fs::read_to_string(work.join("README.md"))
                .unwrap()
                .replace("\r\n", "\n"),
            "hello\nwip\n"
        );
    }
}
