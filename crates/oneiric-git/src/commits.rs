//! The commits on a folder's branch that are not on its base (ADR 0018):
//! newest first, each with its subject, who made it, when, its hash and
//! the lines it adds and removes. Read with the status (ADR 0015).
//!
//! The base is the repository's default branch, as both the local branch
//! and its remote one know it, so a commit on either is left out; on the
//! default branch itself it is the branch's upstream, so what is listed
//! is what is not pushed yet.

use std::path::Path;

use crate::status::{LineCounts, RepoStatus};
use crate::{Git, GitError};

/// The most commits listed; the rest are only counted
/// ([`BranchCommits::omitted`]), so a branch that forked long ago cannot
/// make the status huge.
pub const MAX_COMMITS: usize = 200;

/// The email Claude Code signs its `Co-Authored-By` trailer with.
const CLAUDE_EMAIL: &str = "noreply@anthropic.com";

/// The commits on a branch that are not on its base.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchCommits {
    /// What they are compared with, as the user knows it (`main`, or the
    /// upstream's name, `origin/main`).
    pub base: String,
    /// Newest first, at most [`MAX_COMMITS`].
    pub commits: Vec<BranchCommit>,
    /// How many more there are than `commits` lists.
    pub omitted: usize,
    /// The repository's `user.name`, for the user's own commits' mark.
    pub user_name: Option<String>,
}

/// One commit on a branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchCommit {
    /// Its full hash.
    pub sha: String,
    /// Its hash as git abbreviates it.
    pub short_sha: String,
    /// Its first line.
    pub subject: String,
    pub author: Author,
    /// When it was committed, in milliseconds since the Unix epoch.
    pub committed_at_ms: u64,
    /// The lines it adds and removes against its first parent; a binary
    /// file counts none.
    pub lines: LineCounts,
}

/// Who made a commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Author {
    /// The user: its author's email (or, with none configured, name) is
    /// the repository's `user.email` (`user.name`).
    You,
    /// Claude: a `Co-Authored-By` trailer names Claude (as Claude Code
    /// signs the commits it makes), or Claude is its author. Ahead of
    /// [`Author::You`], since Claude's commits carry the user's name.
    Claude,
    /// Someone else, by name.
    Other(String),
}

/// Who the user is, to tell their commits.
struct Me {
    email: Option<String>,
    name: Option<String>,
}

impl Git {
    /// The commits on `status`'s branch (checked out in `dir`, whose
    /// default remote is `remote`) that are not on its base; `None` when
    /// there is no base to compare with (no default branch known, or on it
    /// with no upstream).
    pub(crate) fn branch_commits(
        &self,
        dir: &Path,
        status: &RepoStatus,
        remote: Option<&str>,
    ) -> Result<Option<BranchCommits>, GitError> {
        self.commits_up_to(dir, status, remote, MAX_COMMITS)
    }

    /// [`Git::branch_commits`], listing at most `limit`.
    fn commits_up_to(
        &self,
        dir: &Path,
        status: &RepoStatus,
        remote: Option<&str>,
        limit: usize,
    ) -> Result<Option<BranchCommits>, GitError> {
        let Some((base, refs)) = self.base(dir, status, remote)? else {
            return Ok(None);
        };
        let mut range = vec!["HEAD".to_owned(), "--not".to_owned()];
        range.extend(refs);
        range.push("--".to_owned());
        let total = self.run(
            dir,
            ["--no-optional-locks", "rev-list", "--count"]
                .into_iter()
                .map(str::to_owned)
                .chain(range.iter().cloned()),
        )?;
        let total: usize = String::from_utf8_lossy(&total).trim().parse().unwrap_or(0);
        let log = self.run(
            dir,
            [
                "--no-optional-locks",
                "log",
                "--no-color",
                "--no-show-signature",
                "--no-ext-diff",
                "--numstat",
                &format!("--max-count={limit}"),
                "--format=%x1e%H%x1f%h%x1f%ct%x1f%an%x1f%ae%x1f%s%x1f\
                 %(trailers:key=Co-authored-by,valueonly,separator=%x1d)",
            ]
            .into_iter()
            .map(str::to_owned)
            .chain(range),
        )?;
        let email = self.config(dir, "user.email");
        let user_name = self.config(dir, "user.name");
        // The name tells the user's commits only with no email set.
        let name = email.is_none().then(|| user_name.clone()).flatten();
        let me = Me { email, name };
        let commits = parse_log(&String::from_utf8_lossy(&log), &me);
        Ok(Some(BranchCommits {
            base,
            omitted: total.saturating_sub(commits.len()),
            commits,
            user_name,
        }))
    }

    /// The base's name and the refs a commit on it may be on.
    fn base(
        &self,
        dir: &Path,
        status: &RepoStatus,
        remote: Option<&str>,
    ) -> Result<Option<(String, Vec<String>)>, GitError> {
        if let Some(default) = &status.default_branch
            && status.branch.as_ref() != Some(default)
        {
            let mut candidates = vec![format!("refs/heads/{default}")];
            if let Some(remote) = remote {
                candidates.push(format!("refs/remotes/{remote}/{default}"));
            }
            // Only the refs that exist, so a base never makes git fail.
            let out = self.run(
                dir,
                ["for-each-ref", "--format=%(refname)"]
                    .into_iter()
                    .map(str::to_owned)
                    .chain(candidates),
            )?;
            let refs: Vec<String> = String::from_utf8_lossy(&out)
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_owned)
                .collect();
            return Ok((!refs.is_empty()).then(|| (default.clone(), refs)));
        }
        let Some(upstream) = status.upstream.as_ref().filter(|upstream| !upstream.gone) else {
            return Ok(None);
        };
        let exists = self
            .run(
                dir,
                [
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    &format!("{}^{{commit}}", upstream.name),
                ],
            )
            .is_ok();
        Ok(exists.then(|| (upstream.name.clone(), vec![upstream.name.clone()])))
    }

    /// A configuration value, if set.
    fn config(&self, dir: &Path, key: &str) -> Option<String> {
        let out = self.run(dir, ["config", "--get", key]).ok()?;
        let value = String::from_utf8_lossy(&out).trim().to_owned();
        (!value.is_empty()).then_some(value)
    }
}

/// Read the log's records: each starts with `\x1e`, then the fields split
/// by `\x1f`, then (on lines after) its `--numstat` lines.
fn parse_log(out: &str, me: &Me) -> Vec<BranchCommit> {
    out.split('\x1e')
        .filter_map(|record| {
            let (header, numstat) = record.split_once('\n').unwrap_or((record, ""));
            let fields: Vec<&str> = header.split('\x1f').collect();
            let [sha, short_sha, time, name, email, subject, trailers] = fields[..] else {
                return None;
            };
            let mut lines = LineCounts::default();
            for line in numstat.lines() {
                let mut parts = line.splitn(3, '\t');
                if let (Some(added), Some(removed), Some(_)) =
                    (parts.next(), parts.next(), parts.next())
                {
                    // A binary file says `-`, and counts none.
                    lines.added = lines.added.saturating_add(added.parse().unwrap_or(0));
                    lines.removed = lines.removed.saturating_add(removed.parse().unwrap_or(0));
                }
            }
            Some(BranchCommit {
                sha: sha.to_owned(),
                short_sha: short_sha.to_owned(),
                subject: subject.to_owned(),
                author: author(name, email, trailers, me),
                committed_at_ms: time
                    .trim()
                    .parse::<u64>()
                    .unwrap_or(0)
                    .saturating_mul(1_000),
                lines,
            })
        })
        .collect()
}

/// Who made a commit by `name` <`email`> whose `Co-Authored-By` trailers'
/// values are `trailers` (split by `\x1d`).
fn author(name: &str, email: &str, trailers: &str, me: &Me) -> Author {
    let co_authored_by_claude = trailers
        .split('\x1d')
        .filter(|value| !value.trim().is_empty())
        .any(|value| {
            let (name, email) = match value.split_once('<') {
                Some((name, email)) => (name, email.trim_end().trim_end_matches('>')),
                None => (value, ""),
            };
            is_claude(name, email)
        });
    if co_authored_by_claude || is_claude(name, email) {
        return Author::Claude;
    }
    let mine = match (&me.email, &me.name) {
        (Some(mine), _) => mine.eq_ignore_ascii_case(email.trim()),
        (None, Some(mine)) => mine == name.trim(),
        (None, None) => false,
    };
    if mine {
        Author::You
    } else {
        Author::Other(name.trim().to_owned())
    }
}

/// Whether `name` <`email`> is Claude: Claude Code's address, or a name
/// that is "Claude" or starts with "Claude " ("Claude Opus 4.5").
fn is_claude(name: &str, email: &str) -> bool {
    let name = name.trim().to_ascii_lowercase();
    email.trim().eq_ignore_ascii_case(CLAUDE_EMAIL)
        || name == "claude"
        || name.starts_with("claude ")
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::Status;

    fn git() -> Git {
        Git::find().unwrap()
    }

    /// A repository on `main` with one commit by the user (Test).
    fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let git = git();
        let root = dir.path();
        git.run(root, ["init", "-q", "-b", "main"]).unwrap();
        git.run(root, ["config", "user.email", "test@example.com"])
            .unwrap();
        git.run(root, ["config", "user.name", "Test"]).unwrap();
        git.run(root, ["config", "core.autocrlf", "false"]).unwrap();
        commit(root, "README.md", "one\n", "first", &[]);
        dir
    }

    /// Write `file` with `text` and commit it with `subject`, then `extra`
    /// arguments to `git commit` (an author, a trailer).
    fn commit(root: &Path, file: &str, text: &str, subject: &str, extra: &[&str]) {
        let git = git();
        fs::write(root.join(file), text).unwrap();
        git.run(root, ["add", "."]).unwrap();
        let mut args = vec!["commit", "-q", "-m", subject];
        args.extend_from_slice(extra);
        git.run(root, args).unwrap();
    }

    fn commits(dir: &Path) -> Option<BranchCommits> {
        match git().status(dir).unwrap() {
            Status::Repository(status) => status.commits,
            Status::NotARepository => panic!("not a repository"),
        }
    }

    #[test]
    fn a_branch_lists_its_own_commits_newest_first_with_their_lines() {
        let repo = repo();
        let root = repo.path();
        git().run(root, ["switch", "-q", "-c", "feature"]).unwrap();
        commit(root, "a.txt", "1\n2\n3\n", "Add a", &[]);
        commit(root, "a.txt", "1\nchanged\n", "Change a", &[]);

        let commits = commits(root).unwrap();
        assert_eq!(commits.base, "main");
        assert_eq!(commits.omitted, 0);
        let subjects: Vec<&str> = commits.commits.iter().map(|c| c.subject.as_str()).collect();
        assert_eq!(subjects, ["Change a", "Add a"]);
        assert_eq!(
            commits.commits[0].lines,
            LineCounts {
                added: 1,
                removed: 2
            }
        );
        assert_eq!(
            commits.commits[1].lines,
            LineCounts {
                added: 3,
                removed: 0
            }
        );
        let newest = &commits.commits[0];
        assert_eq!(newest.sha.len(), 40);
        assert!(newest.sha.starts_with(&newest.short_sha));
        assert!(newest.committed_at_ms > 1_600_000_000_000);
    }

    #[test]
    fn who_made_each_commit_is_told_by_its_trailer_and_author() {
        let repo = repo();
        let root = repo.path();
        git().run(root, ["switch", "-q", "-c", "feature"]).unwrap();
        commit(root, "a.txt", "a\n", "Mine", &[]);
        commit(
            root,
            "b.txt",
            "b\n",
            "Claude's",
            &[
                "-m",
                "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>",
            ],
        );
        commit(
            root,
            "c.txt",
            "c\n",
            "Theirs",
            &["--author", "Ada Lovelace <ada@example.com>"],
        );

        let authors: Vec<Author> = commits(root)
            .unwrap()
            .commits
            .into_iter()
            .map(|commit| commit.author)
            .collect();
        assert_eq!(
            authors,
            [
                Author::Other("Ada Lovelace".into()),
                Author::Claude,
                Author::You
            ]
        );
    }

    #[test]
    fn commits_on_the_default_branch_after_the_fork_are_left_out() {
        let repo = repo();
        let root = repo.path();
        let git = git();
        git.run(root, ["switch", "-q", "-c", "feature"]).unwrap();
        commit(root, "a.txt", "a\n", "On feature", &[]);
        git.run(root, ["switch", "-q", "main"]).unwrap();
        commit(root, "m.txt", "m\n", "On main", &[]);
        git.run(root, ["switch", "-q", "feature"]).unwrap();
        git.run(root, ["merge", "-q", "--no-edit", "main"]).unwrap();

        let subjects: Vec<String> = commits(root)
            .unwrap()
            .commits
            .into_iter()
            .map(|commit| commit.subject)
            .collect();
        assert_eq!(subjects.len(), 2, "{subjects:?}");
        assert!(subjects.contains(&"On feature".to_owned()));
        assert!(!subjects.contains(&"On main".to_owned()));
    }

    #[test]
    fn on_the_default_branch_the_commits_not_pushed_are_listed() {
        let remote = repo();
        let clone = tempfile::tempdir().unwrap();
        let git = git();
        git.run(
            clone.path(),
            [
                std::ffi::OsStr::new("clone"),
                std::ffi::OsStr::new("-q"),
                remote.path().as_os_str(),
                std::ffi::OsStr::new("."),
            ],
        )
        .unwrap();
        let root = clone.path();
        git.run(root, ["config", "user.email", "test@example.com"])
            .unwrap();
        git.run(root, ["config", "user.name", "Test"]).unwrap();
        commit(root, "a.txt", "a\n", "Not pushed", &[]);

        let commits = commits(root).unwrap();
        assert_eq!(commits.base, "origin/main");
        let subjects: Vec<&str> = commits.commits.iter().map(|c| c.subject.as_str()).collect();
        assert_eq!(subjects, ["Not pushed"]);
    }

    #[test]
    fn with_no_base_there_is_no_list() {
        let repo = repo();
        // On the default branch, with no upstream to compare with.
        assert_eq!(commits(repo.path()), None);
        let root = repo.path();
        git().run(root, ["branch", "-q", "-m", "trunk"]).unwrap();
        // No default branch known at all.
        assert_eq!(commits(root), None);
    }

    #[test]
    fn a_detached_head_is_compared_with_the_default_branch() {
        let repo = repo();
        let root = repo.path();
        git().run(root, ["switch", "-q", "--detach"]).unwrap();
        commit(root, "a.txt", "a\n", "Detached", &[]);
        let commits = commits(root).unwrap();
        assert_eq!(commits.base, "main");
        assert_eq!(commits.commits.len(), 1);
    }

    #[test]
    fn a_repository_with_no_commit_has_no_list() {
        let dir = tempfile::tempdir().unwrap();
        git()
            .run(dir.path(), ["init", "-q", "-b", "feature"])
            .unwrap();
        assert_eq!(commits(dir.path()), None);
    }

    #[test]
    fn commits_past_the_cap_are_only_counted() {
        let repo = repo();
        let root = repo.path();
        git().run(root, ["switch", "-q", "-c", "feature"]).unwrap();
        for n in 0..4 {
            commit(root, "a.txt", &format!("{n}\n"), &format!("c{n}"), &[]);
        }
        let Status::Repository(status) = git().status(root).unwrap() else {
            panic!("not a repository");
        };
        let commits = git()
            .commits_up_to(root, &status, None, 3)
            .unwrap()
            .unwrap();
        let subjects: Vec<&str> = commits.commits.iter().map(|c| c.subject.as_str()).collect();
        assert_eq!(subjects, ["c3", "c2", "c1"]);
        assert_eq!(commits.omitted, 1);
    }

    #[test]
    fn log_records_are_read_field_by_field() {
        let me = Me {
            email: Some("Me@Example.com".into()),
            name: None,
        };
        let out = "\x1eaaaa\x1fa\x1f1700000000\x1fMe\x1fme@example.com\x1fSubject\x1f\n\n\
                   2\t1\tsrc/a.rs\n-\t-\tlogo.png\n3\t0\t{old => new}.rs\n\
                   \x1ebbbb\x1fb\x1f1700000001\x1fX\x1fx@example.com\x1fMerge\x1f\
                   Someone <s@example.com>\x1dclaude <noreply@anthropic.com>\n";
        let commits = parse_log(out, &me);
        assert_eq!(commits.len(), 2);
        assert_eq!(commits[0].author, Author::You);
        assert_eq!(commits[0].committed_at_ms, 1_700_000_000_000);
        assert_eq!(
            commits[0].lines,
            LineCounts {
                added: 5,
                removed: 1
            }
        );
        assert_eq!(commits[1].author, Author::Claude);
        assert_eq!(commits[1].lines, LineCounts::default());
    }

    #[test]
    fn only_claude_is_claude() {
        assert!(is_claude("Claude", "x@example.com"));
        assert!(is_claude("Claude Sonnet 4", ""));
        assert!(is_claude("Bot", "NOREPLY@anthropic.com"));
        assert!(!is_claude("Claudette", "c@example.com"));
        assert!(!is_claude("Jean-Claude", "j@example.com"));
    }
}
