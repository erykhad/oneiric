//! The review pane's History tab (ADR 0018; the design canvas's
//! GitCommits board, whose Commits tab needs a pull request): the commits
//! on the selected thread's branch that are not on its base, as the
//! daemon reads them with its git status ([`WireBranchCommits`]).
//!
//! The daemon says which commits, who made each and how many lines each
//! changes; this model lays them out, newest first, under a divider for
//! each local day, each as its subject over who made it, how long ago and
//! its short hash, with its lines added and removed. With nothing to list
//! it says why. A commit's checks need GitHub and come later.

use oneiric_protocol::git::{WireBranchCommits, WireCommit, WireCommitAuthor, WireGitStatus};

use super::age;
use super::changes::NOT_A_REPOSITORY_LABEL;
use super::transcript::{day_label, local_day};

/// What the tab says until the status comes.
pub const READING_LABEL: &str = "Reading commits…";
/// What it says for a thread in no project.
pub const NO_PROJECT_LABEL: &str = "No project, so no commits to show";
/// What it says with no base to compare the branch with.
pub const NO_BASE_LABEL: &str = "No default branch to compare with";

/// What the tab's body shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitsBody {
    /// A line saying why there is nothing to list.
    Empty(String),
    /// The commits ([`rows`]).
    Commits,
}

/// One row of the list, top to bottom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitRow {
    /// The local day the commits under it were made: "Today".
    Day(String),
    Commit(CommitLine),
    /// How many commits the daemon left out: "12 more commits".
    Omitted(String),
}

/// What a commit's row shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitLine {
    pub subject: String,
    /// The mark before it: Claude's, or the maker's initial.
    pub mark: AuthorMark,
    /// Who made it: "Claude", "you" or their name.
    pub who: String,
    /// How long ago: "now", "4m", "2h".
    pub age: String,
    pub short_sha: String,
    /// Lines added and removed: "+6", "−2".
    pub lines: (String, String),
    /// The whole hash and subject, for the tooltip.
    pub title: String,
}

/// The mark before a commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthorMark {
    Claude,
    /// A person, by the initial in their round badge.
    Initial(String),
}

/// What the tab shows for `status`.
pub fn body(status: Option<&WireGitStatus>) -> CommitsBody {
    match status {
        None => CommitsBody::Empty(READING_LABEL.to_owned()),
        Some(WireGitStatus::NoProject) => CommitsBody::Empty(NO_PROJECT_LABEL.to_owned()),
        Some(WireGitStatus::NotARepository) => {
            CommitsBody::Empty(NOT_A_REPOSITORY_LABEL.to_owned())
        }
        Some(WireGitStatus::Unavailable { message }) => {
            CommitsBody::Empty(format!("Git status unavailable: {message}"))
        }
        Some(WireGitStatus::Repository(repo)) => match &repo.commits {
            None => CommitsBody::Empty(NO_BASE_LABEL.to_owned()),
            Some(commits) if commits.commits.is_empty() => {
                CommitsBody::Empty(format!("No commits that are not on {}", commits.base))
            }
            Some(_) => CommitsBody::Commits,
        },
    }
}

/// The list's rows for `status`: the commits in the daemon's order
/// (newest first), a day divider before the first of each local day
/// (local time being `utc_offset_ms` ahead of UTC), then how many it left
/// out. Ages are as of `now_ms`.
pub fn rows(status: Option<&WireGitStatus>, now_ms: u64, utc_offset_ms: i64) -> Vec<CommitRow> {
    let Some(commits) = branch_commits(status) else {
        return Vec::new();
    };
    let today = local_day(now_ms, utc_offset_ms);
    let mut rows = Vec::new();
    let mut last_day = None;
    for commit in &commits.commits {
        let day = local_day(commit.committed_at_ms, utc_offset_ms);
        if last_day != Some(day) {
            rows.push(CommitRow::Day(day_label(day, today)));
            last_day = Some(day);
        }
        rows.push(CommitRow::Commit(line(
            commit,
            commits.user_name.as_deref(),
            now_ms,
        )));
    }
    match commits.omitted {
        0 => {}
        1 => rows.push(CommitRow::Omitted("1 more commit".to_owned())),
        more => rows.push(CommitRow::Omitted(format!("{more} more commits"))),
    }
    rows
}

fn branch_commits(status: Option<&WireGitStatus>) -> Option<&WireBranchCommits> {
    match status {
        Some(WireGitStatus::Repository(repo)) => repo.commits.as_ref(),
        _ => None,
    }
}

/// `user_name` is git's `user.name`, for the user's own commits' mark.
fn line(commit: &WireCommit, user_name: Option<&str>, now_ms: u64) -> CommitLine {
    let (mark, who) = match &commit.author {
        WireCommitAuthor::Claude => (AuthorMark::Claude, "Claude".to_owned()),
        WireCommitAuthor::You => (
            AuthorMark::Initial(user_name.map_or_else(|| "Y".to_owned(), initial)),
            "you".to_owned(),
        ),
        WireCommitAuthor::Other { name } => (AuthorMark::Initial(initial(name)), name.clone()),
    };
    CommitLine {
        subject: commit.subject.clone(),
        mark,
        who,
        age: age(commit.committed_at_ms, now_ms),
        short_sha: commit.short_sha.clone(),
        lines: (format!("+{}", commit.added), format!("−{}", commit.removed)),
        title: format!("{} {}", commit.sha, commit.subject),
    }
}

/// A name's first letter, upper-cased; `?` for an empty name.
fn initial(name: &str) -> String {
    name.trim()
        .chars()
        .next()
        .map_or_else(|| "?".to_owned(), |first| first.to_uppercase().collect())
}

/// Commits for the gallery and tests, as of `now_ms`: Claude's a minute
/// ago and the user's two hours ago (today, in UTC, for a `now_ms` past
/// 03:00), then a colleague's three days ago.
pub fn fixture_commits(now_ms: u64) -> WireBranchCommits {
    const MINUTE: u64 = 60_000;
    let commit = |sha: &str, subject: &str, author, minutes: u64, lines: (u32, u32)| WireCommit {
        sha: format!("{sha}{}", "0".repeat(33)),
        short_sha: sha.to_owned(),
        subject: subject.to_owned(),
        author,
        committed_at_ms: now_ms - minutes * MINUTE,
        added: lines.0,
        removed: lines.1,
    };
    WireBranchCommits {
        base: "main".into(),
        commits: vec![
            commit(
                "e7f0c21",
                "Remove unused formatRow import",
                WireCommitAuthor::Claude,
                1,
                (0, 1),
            ),
            commit(
                "8d2b771",
                "Wire limiter into /api/export",
                WireCommitAuthor::You,
                120,
                (6, 2),
            ),
            commit(
                "c19e0a4",
                "Add Redis-backed rate limiter",
                WireCommitAuthor::You,
                130,
                (131, 0),
            ),
            commit(
                "a03b9f2",
                "Pin the Redis client's version",
                WireCommitAuthor::Other {
                    name: "ada lovelace".into(),
                },
                3 * 24 * 60,
                (2, 2),
            ),
        ],
        omitted: 0,
        user_name: None,
    }
}

#[cfg(test)]
mod tests {
    use oneiric_protocol::git::WireRepoStatus;

    use super::*;

    /// 2026-12-20 12:00 UTC.
    const NOON: u64 = 1_797_768_000_000;

    fn repo(commits: Option<WireBranchCommits>) -> WireGitStatus {
        WireGitStatus::Repository(WireRepoStatus {
            branch: Some("oneiric/thread-4".into()),
            upstream: None,
            files: Vec::new(),
            omitted: 0,
            default_branch: Some("main".into()),
            has_remote: false,
            commits,
        })
    }

    #[test]
    fn commits_are_grouped_by_local_day_newest_first() {
        let status = repo(Some(fixture_commits(NOON)));
        let rows = rows(Some(&status), NOON, 0);
        let shape: Vec<String> = rows
            .iter()
            .map(|row| match row {
                CommitRow::Day(day) => format!("# {day}"),
                CommitRow::Commit(line) => line.short_sha.clone(),
                CommitRow::Omitted(text) => text.clone(),
            })
            .collect();
        assert_eq!(
            shape,
            [
                "# Today",
                "e7f0c21",
                "8d2b771",
                "c19e0a4",
                "# Thu 17 Dec",
                "a03b9f2"
            ]
        );
    }

    /// The user's own commits carry their initial, from git's `user.name`.
    #[test]
    fn your_commits_carry_your_initial() {
        let mut commits = fixture_commits(NOON);
        commits.user_name = Some("eryk".into());
        let status = repo(Some(commits));
        let marks: Vec<AuthorMark> = rows(Some(&status), NOON, 0)
            .into_iter()
            .filter_map(|row| match row {
                CommitRow::Commit(line) if line.who == "you" => Some(line.mark),
                _ => None,
            })
            .collect();
        assert!(!marks.is_empty());
        assert!(
            marks
                .iter()
                .all(|mark| *mark == AuthorMark::Initial("E".into()))
        );
    }

    #[test]
    fn a_commit_says_who_made_it_when_and_its_lines() {
        let status = repo(Some(fixture_commits(NOON)));
        let lines: Vec<CommitLine> = rows(Some(&status), NOON, 0)
            .into_iter()
            .filter_map(|row| match row {
                CommitRow::Commit(line) => Some(line),
                _ => None,
            })
            .collect();
        assert_eq!(lines[0].mark, AuthorMark::Claude);
        assert_eq!(
            (lines[0].who.as_str(), lines[0].age.as_str()),
            ("Claude", "1m")
        );
        assert_eq!(lines[0].lines, ("+0".to_owned(), "−1".to_owned()));
        assert_eq!(lines[1].mark, AuthorMark::Initial("Y".into()));
        assert_eq!(
            (lines[1].who.as_str(), lines[1].age.as_str()),
            ("you", "2h")
        );
        assert_eq!(lines[3].mark, AuthorMark::Initial("A".into()));
        assert_eq!(lines[3].who, "ada lovelace");
        assert!(lines[0].title.ends_with(" Remove unused formatRow import"));
    }

    #[test]
    fn the_day_falls_at_local_midnight() {
        // 00:30 UTC: still yesterday ten hours behind.
        let mut commits = fixture_commits(NOON);
        commits.commits.truncate(1);
        commits.commits[0].committed_at_ms = NOON - 11 * 3_600_000 - 30 * 60_000;
        let status = repo(Some(commits));
        assert_eq!(
            rows(Some(&status), NOON, 0)[0],
            CommitRow::Day("Today".into())
        );
        assert_eq!(
            rows(Some(&status), NOON, -10 * 3_600_000)[0],
            CommitRow::Day("Yesterday".into())
        );
    }

    #[test]
    fn commits_left_out_are_counted() {
        let mut commits = fixture_commits(NOON);
        commits.omitted = 12;
        let status = repo(Some(commits));
        assert_eq!(
            rows(Some(&status), NOON, 0).last(),
            Some(&CommitRow::Omitted("12 more commits".into()))
        );
    }

    #[test]
    fn with_nothing_to_list_the_tab_says_why() {
        let empty = |status: Option<&WireGitStatus>| match body(status) {
            CommitsBody::Empty(text) => text,
            CommitsBody::Commits => panic!("expected nothing to list"),
        };
        assert_eq!(empty(None), READING_LABEL);
        assert_eq!(
            empty(Some(&WireGitStatus::NoProject)),
            "No project, so no commits to show"
        );
        assert_eq!(
            empty(Some(&WireGitStatus::NotARepository)),
            NOT_A_REPOSITORY_LABEL
        );
        assert_eq!(empty(Some(&repo(None))), NO_BASE_LABEL);
        let none = WireBranchCommits {
            base: "main".into(),
            commits: Vec::new(),
            omitted: 0,
            user_name: None,
        };
        assert_eq!(
            empty(Some(&repo(Some(none)))),
            "No commits that are not on main"
        );
        assert_eq!(
            body(Some(&repo(Some(fixture_commits(NOON))))),
            CommitsBody::Commits
        );
        assert!(rows(Some(&repo(None)), NOON, 0).is_empty());
    }
}
