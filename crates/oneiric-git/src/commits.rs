//! A folder's commit history (ADR 0019): the commits `HEAD` reaches,
//! newest first, in two groups. **Local** ones no remote-tracking branch
//! has, so they were never pushed anywhere. **Remote** ones a remote has,
//! whichever branch it is on. Each commit has its subject, who made it,
//! when, and its hash. Read with the status (ADR 0015).

use std::collections::HashSet;
use std::path::Path;

use crate::{Git, GitError};

/// The most commits listed, local and remote together; past it the
/// history is only said to go on ([`BranchCommits::more`]), so a long
/// history cannot make the status huge.
pub const MAX_HISTORY: usize = 500;

/// The email Claude Code signs its `Co-Authored-By` trailer with.
const CLAUDE_EMAIL: &str = "noreply@anthropic.com";

/// The commits `HEAD` reaches, local ones apart from remote ones.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchCommits {
    /// The commits on no remote-tracking branch (`HEAD --not --remotes`),
    /// newest first. With no remote at all, every commit.
    pub local: Vec<BranchCommit>,
    /// The commits a remote-tracking branch has, newest first.
    pub remote: Vec<BranchCommit>,
    /// Whether the history goes on past [`MAX_HISTORY`].
    pub more: bool,
    /// The repository's `user.name`, for the user's own commits.
    pub user_name: Option<String>,
}

/// One commit.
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

/// What `git log` prints for a commit: a record separator, then its
/// fields split by unit separators.
const LOG_FORMAT: &str = "--format=%x1e%H%x1f%h%x1f%ct%x1f%an%x1f%ae%x1f%s%x1f\
                          %(trailers:key=Co-authored-by,valueonly,separator=%x1d)";

impl Git {
    /// The commits `HEAD` reaches in `dir`, which has at least one.
    pub(crate) fn branch_commits(&self, dir: &Path) -> Result<BranchCommits, GitError> {
        self.commits_up_to(dir, MAX_HISTORY)
    }

    /// [`Git::branch_commits`], listing at most `limit`: the local
    /// commits from one `git log`, then the remote ones from the newest
    /// of the whole history, less the local ones.
    fn commits_up_to(&self, dir: &Path, limit: usize) -> Result<BranchCommits, GitError> {
        let (me, user_name) = self.me(dir);
        let local_range = ["HEAD", "--not", "--remotes"].map(str::to_owned);
        let mut local = self.log(dir, limit + 1, &local_range, &me)?;
        if local.len() > limit {
            local.truncate(limit);
            return Ok(BranchCommits {
                local,
                remote: Vec::new(),
                more: true,
                user_name,
            });
        }
        // The newest `limit + 1` of the history hold every local commit
        // at most, so past them there are still `room + 1` others if the
        // history has that many.
        let room = limit - local.len();
        let local_shas: HashSet<&str> = local.iter().map(|commit| commit.sha.as_str()).collect();
        let mut remote: Vec<BranchCommit> = self
            .log(dir, limit + 1, &["HEAD".to_owned()], &me)?
            .into_iter()
            .filter(|commit| !local_shas.contains(commit.sha.as_str()))
            .collect();
        let more = remote.len() > room;
        remote.truncate(room);
        Ok(BranchCommits {
            local,
            remote,
            more,
            user_name,
        })
    }

    /// Who the user is, to tell their commits, and their `user.name`, in
    /// one `git config` read.
    fn me(&self, dir: &Path) -> (Me, Option<String>) {
        // Git exits 1 when neither is set.
        let out = self
            .run(dir, ["config", "--get-regexp", r"^user\.(name|email)$"])
            .unwrap_or_default();
        let (mut email, mut user_name) = (None, None);
        for line in String::from_utf8_lossy(&out).lines() {
            let (key, value) = line.split_once(' ').unwrap_or((line, ""));
            let value = value.trim();
            if value.is_empty() {
                continue;
            }
            // The last of several wins, as with `git config --get`.
            match key {
                "user.email" => email = Some(value.to_owned()),
                "user.name" => user_name = Some(value.to_owned()),
                _ => {}
            }
        }
        // The name tells the user's commits only with no email set.
        let name = email.is_none().then(|| user_name.clone()).flatten();
        (Me { email, name }, user_name)
    }

    /// At most `limit` commits of `revisions`, newest first.
    fn log(
        &self,
        dir: &Path,
        limit: usize,
        revisions: &[String],
        me: &Me,
    ) -> Result<Vec<BranchCommit>, GitError> {
        let out = self.run(
            dir,
            [
                "--no-optional-locks",
                "log",
                "--no-color",
                "--no-show-signature",
                &format!("--max-count={limit}"),
                LOG_FORMAT,
            ]
            .into_iter()
            .map(str::to_owned)
            .chain(revisions.iter().cloned())
            .chain(["--".to_owned()]),
        )?;
        Ok(parse_log(&String::from_utf8_lossy(&out), me))
    }
}

/// Read the log's records: each starts with `\x1e`, then the fields split
/// by `\x1f`.
fn parse_log(out: &str, me: &Me) -> Vec<BranchCommit> {
    out.split('\x1e')
        .filter_map(|record| {
            let fields: Vec<&str> = record
                .trim_end_matches(['\r', '\n'])
                .split('\x1f')
                .collect();
            let [sha, short_sha, time, name, email, subject, trailers] = fields[..] else {
                return None;
            };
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
/// that is "Claude" and a model's family ("Claude Opus 4.5"), so a person
/// called Claude is not taken for it.
fn is_claude(name: &str, email: &str) -> bool {
    const FAMILIES: [&str; 4] = ["opus", "sonnet", "haiku", "fable"];
    let name = name.trim().to_ascii_lowercase();
    let mut words = name.split_whitespace();
    email.trim().eq_ignore_ascii_case(CLAUDE_EMAIL)
        || (words.next() == Some("claude")
            && words
                .next()
                .is_some_and(|family| FAMILIES.contains(&family)))
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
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
        configure(root);
        commit(root, "README.md", "one\n", "first", &[]);
        dir
    }

    fn configure(root: &Path) {
        let git = git();
        git.run(root, ["config", "user.email", "test@example.com"])
            .unwrap();
        git.run(root, ["config", "user.name", "Test"]).unwrap();
        git.run(root, ["config", "core.autocrlf", "false"]).unwrap();
    }

    /// A clone of `origin`, its user set.
    fn clone(origin: &Path) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        git()
            .run(
                dir.path(),
                [
                    OsStr::new("clone"),
                    OsStr::new("-q"),
                    origin.as_os_str(),
                    OsStr::new("."),
                ],
            )
            .unwrap();
        configure(dir.path());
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
        match git().status(dir, "main").unwrap() {
            Status::Repository(status) => status.commits.map(|commits| commits.unwrap()),
            Status::NotARepository => panic!("not a repository"),
        }
    }

    fn subjects(commits: &[BranchCommit]) -> Vec<&str> {
        commits.iter().map(|c| c.subject.as_str()).collect()
    }

    #[test]
    fn with_no_remote_every_commit_is_local_newest_first() {
        let repo = repo();
        let root = repo.path();
        git().run(root, ["switch", "-q", "-c", "feature"]).unwrap();
        commit(root, "a.txt", "a\n", "Add a", &[]);
        commit(root, "a.txt", "b\n", "Change a", &[]);

        let commits = commits(root).unwrap();
        assert_eq!(subjects(&commits.local), ["Change a", "Add a", "first"]);
        assert_eq!(commits.remote, []);
        assert!(!commits.more);
        assert_eq!(commits.user_name.as_deref(), Some("Test"));
        let newest = &commits.local[0];
        assert_eq!(newest.sha.len(), 40);
        assert!(newest.sha.starts_with(&newest.short_sha));
        assert!(newest.committed_at_ms > 1_600_000_000_000);
    }

    #[test]
    fn pushed_commits_are_remote_and_the_rest_local() {
        let origin = repo();
        commit(origin.path(), "b.txt", "b\n", "second", &[]);
        let clone = clone(origin.path());
        let root = clone.path();
        git().run(root, ["switch", "-q", "-c", "feature"]).unwrap();
        commit(root, "a.txt", "a\n", "Not pushed", &[]);

        let commits = commits(root).unwrap();
        assert_eq!(subjects(&commits.local), ["Not pushed"]);
        assert_eq!(subjects(&commits.remote), ["second", "first"]);
        assert!(!commits.more);
    }

    #[test]
    fn with_nothing_local_the_whole_history_is_remote() {
        let origin = repo();
        commit(origin.path(), "b.txt", "b\n", "second", &[]);
        let clone = clone(origin.path());
        let commits = commits(clone.path()).unwrap();
        assert_eq!(commits.local, []);
        assert_eq!(subjects(&commits.remote), ["second", "first"]);
    }

    #[test]
    fn the_users_name_is_read_whole() {
        let repo = repo();
        git()
            .run(repo.path(), ["config", "user.name", "Ada Lovelace"])
            .unwrap();
        let commits = commits(repo.path()).unwrap();
        assert_eq!(commits.user_name.as_deref(), Some("Ada Lovelace"));
        assert_eq!(commits.local[0].author, Author::You);
    }

    #[test]
    fn what_a_merge_brings_from_the_remote_stays_remote() {
        let origin = repo();
        let clone = clone(origin.path());
        let root = clone.path();
        let git = git();
        git.run(root, ["switch", "-q", "-c", "feature"]).unwrap();
        commit(root, "a.txt", "a\n", "On feature", &[]);
        commit(origin.path(), "m.txt", "m\n", "On main", &[]);
        git.run(root, ["fetch", "-q"]).unwrap();
        git.run(root, ["merge", "-q", "--no-edit", "origin/main"])
            .unwrap();

        let commits = commits(root).unwrap();
        let local = subjects(&commits.local);
        assert_eq!(local.len(), 2, "{local:?}");
        assert!(local.contains(&"On feature"));
        assert!(local[0].starts_with("Merge"), "{local:?}");
        let remote = subjects(&commits.remote);
        assert_eq!(remote.len(), 2, "{remote:?}");
        assert!(remote.contains(&"On main") && remote.contains(&"first"));
    }

    #[test]
    fn who_made_each_commit_is_told_by_its_trailer_and_author() {
        let repo = repo();
        let root = repo.path();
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
            .local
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
    fn a_detached_head_lists_its_history() {
        let repo = repo();
        let root = repo.path();
        git().run(root, ["switch", "-q", "--detach"]).unwrap();
        commit(root, "a.txt", "a\n", "Detached", &[]);
        assert_eq!(
            subjects(&commits(root).unwrap().local),
            ["Detached", "first"]
        );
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
    fn past_the_cap_the_history_is_said_to_go_on() {
        let origin = repo();
        for n in 0..3 {
            commit(
                origin.path(),
                "o.txt",
                &format!("{n}\n"),
                &format!("o{n}"),
                &[],
            );
        }
        let clone = clone(origin.path());
        let root = clone.path();
        for n in 0..2 {
            commit(root, "l.txt", &format!("{n}\n"), &format!("l{n}"), &[]);
        }
        let git = git();

        // Room for the local ones and some remote ones.
        let some = git.commits_up_to(root, 4).unwrap();
        assert_eq!(subjects(&some.local), ["l1", "l0"]);
        assert_eq!(subjects(&some.remote), ["o2", "o1"]);
        assert!(some.more);
        // Room for the local ones only.
        let local = git.commits_up_to(root, 2).unwrap();
        assert_eq!((local.local.len(), local.remote.len()), (2, 0));
        assert!(local.more);
        // Not even for those.
        let fewer = git.commits_up_to(root, 1).unwrap();
        assert_eq!(subjects(&fewer.local), ["l1"]);
        assert!(fewer.more);
        // Room for all of it.
        let all = git.commits_up_to(root, 6).unwrap();
        assert_eq!(all.local.len() + all.remote.len(), 6);
        assert!(!all.more);
    }

    #[test]
    fn log_records_are_read_field_by_field() {
        let me = Me {
            email: Some("Me@Example.com".into()),
            name: None,
        };
        let out = "\x1eaaaa\x1fa\x1f1700000000\x1fMe\x1fme@example.com\x1fSubject\x1f\n\
                   \x1ebbbb\x1fb\x1f1700000001\x1fX\x1fx@example.com\x1fMerge\x1f\
                   Someone <s@example.com>\x1dclaude <noreply@anthropic.com>\n";
        let commits = parse_log(out, &me);
        assert_eq!(commits.len(), 2);
        assert_eq!(commits[0].author, Author::You);
        assert_eq!(commits[0].committed_at_ms, 1_700_000_000_000);
        assert_eq!(commits[0].subject, "Subject");
        assert_eq!(commits[1].author, Author::Claude);
    }

    #[test]
    fn only_claude_is_claude() {
        assert!(is_claude("Claude", "noreply@anthropic.com"));
        assert!(is_claude("Claude Sonnet 4", ""));
        assert!(is_claude("Bot", "NOREPLY@anthropic.com"));
        assert!(!is_claude("Claude", "claude@corp.fr"));
        assert!(!is_claude("Claude Dupont", "claude@corp.fr"));
        assert!(!is_claude("Claudette", "c@example.com"));
        assert!(!is_claude("Jean-Claude", "j@example.com"));
    }
}
