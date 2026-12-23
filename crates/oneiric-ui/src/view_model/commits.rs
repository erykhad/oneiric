//! The review pane's History tab (ADR 0019), as Zed's git panel draws its
//! History tab: the commits the selected thread's `HEAD` reaches, as the
//! daemon reads them with its git status ([`WireBranchCommits`]), the
//! ones never pushed under a "Local" title and the ones a remote has
//! under a "Remote" one.
//!
//! The daemon says which commits, which group each is in and who made
//! each; this model lays them out, newest first, each as its subject
//! (with Zed's "unpushed" arrow on a local commit when there is a remote
//! to push to) over who made it, when (how long ago in Zed's words, "5
//! minutes ago", "Yesterday", or the date, as [`DateFormat`] has it) and
//! its short hash. With nothing to list it says why.

use oneiric_protocol::git::{
    WireBranchCommits, WireCommitAuthor, WireGitStatus, WireHistoryCommit,
};

use super::changes::NOT_A_REPOSITORY_LABEL;
use super::git_panel::DateFormat;
use super::transcript::{MONTHS, civil, clock, local_day};

/// What the tab says until the status comes.
pub const READING_LABEL: &str = "Loading Commit History…";
/// What it says for a thread in no project.
pub const NO_PROJECT_LABEL: &str = "No repository found";
/// What it says in a repository with no commit yet, as Zed does.
pub const NO_COMMITS_LABEL: &str = "No commits yet";
/// The header over the commits never pushed.
pub const LOCAL_TITLE: &str = "Local";
/// The header over the commits a remote has.
pub const REMOTE_TITLE: &str = "Remote";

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
    /// A group's title: [`LOCAL_TITLE`] or [`REMOTE_TITLE`].
    Group(&'static str),
    Commit(CommitLine),
    /// The history goes on past what the daemon sent: "Showing 500
    /// commits".
    More(String),
}

/// What a commit's row shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitLine {
    pub subject: String,
    /// The mark before who made it: Claude's, or the maker's initial.
    pub mark: AuthorMark,
    /// Who made it: "Claude", the user's or someone else's name.
    pub who: String,
    /// When it was made, as the user has dates said: "2 hours ago".
    pub date: String,
    /// The day and time it was made, for its tooltip.
    pub made_at: String,
    pub short_sha: String,
    /// Whether it carries Zed's "unpushed" arrow: local, with a remote to
    /// push it to.
    pub unpushed: bool,
    /// What its tooltip says under the subject: "Contains Unpushed
    /// Changes — e7f0c21", or the short hash.
    pub detail: String,
}

/// The mark before who made a commit.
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
            CommitsBody::Empty(format!("Failed to load commit history: {message}"))
        }
        Some(WireGitStatus::Repository(repo)) => match (&repo.commits, &repo.commits_unavailable) {
            (Some(commits), _) if !commits.local.is_empty() || !commits.remote.is_empty() => {
                CommitsBody::Commits
            }
            (_, Some(message)) => {
                CommitsBody::Empty(format!("Failed to load commit history: {message}"))
            }
            _ => CommitsBody::Empty(NO_COMMITS_LABEL.to_owned()),
        },
    }
}

/// The list's rows for `status`: the local commits under their title,
/// then the remote ones under theirs (a group with none left out), each
/// in the daemon's order (newest first), then whether the history goes
/// on. Dates are in `format`, ages as of `now_ms`, days falling at local
/// midnight, local time being `utc_offset_ms` ahead of UTC.
pub fn rows(
    status: Option<&WireGitStatus>,
    now_ms: u64,
    utc_offset_ms: i64,
    format: DateFormat,
) -> Vec<CommitRow> {
    let Some(WireGitStatus::Repository(repo)) = status else {
        return Vec::new();
    };
    let Some(commits) = &repo.commits else {
        return Vec::new();
    };
    let user_name = commits.user_name.as_deref();
    let mut rows = Vec::with_capacity(commits.local.len() + commits.remote.len() + 3);
    let groups = [
        (LOCAL_TITLE, &commits.local, repo.has_remote),
        (REMOTE_TITLE, &commits.remote, false),
    ];
    for (title, group, unpushed) in groups {
        if group.is_empty() {
            continue;
        }
        rows.push(CommitRow::Group(title));
        rows.extend(group.iter().map(|commit| {
            CommitRow::Commit(line(
                commit,
                user_name,
                unpushed,
                (now_ms, utc_offset_ms),
                format,
            ))
        }));
    }
    if commits.more {
        let shown = commits.local.len() + commits.remote.len();
        rows.push(CommitRow::More(format!("Showing {shown} commits")));
    }
    rows
}

/// `user_name` is git's `user.name`, for the user's own commits.
fn line(
    commit: &WireHistoryCommit,
    user_name: Option<&str>,
    unpushed: bool,
    (now_ms, utc_offset_ms): (u64, i64),
    format: DateFormat,
) -> CommitLine {
    let (mark, who) = match &commit.author {
        WireCommitAuthor::Claude => (AuthorMark::Claude, "Claude".to_owned()),
        WireCommitAuthor::You => match user_name {
            Some(name) => (AuthorMark::Initial(initial(name)), name.to_owned()),
            None => (AuthorMark::Initial("Y".to_owned()), "You".to_owned()),
        },
        WireCommitAuthor::Other { name } => (AuthorMark::Initial(initial(name)), name.clone()),
    };
    let detail = if unpushed {
        format!("Contains Unpushed Changes — {}", commit.short_sha)
    } else {
        commit.short_sha.clone()
    };
    CommitLine {
        subject: commit.subject.clone(),
        mark,
        who,
        date: commit_date(commit.committed_at_ms, now_ms, utc_offset_ms, format),
        made_at: commit_date(
            commit.committed_at_ms,
            now_ms,
            utc_offset_ms,
            DateFormat::Absolute,
        ),
        short_sha: commit.short_sha.clone(),
        unpushed,
        detail,
    }
}

/// A name's first letter, upper-cased; `?` for an empty name.
fn initial(name: &str) -> String {
    name.trim()
        .chars()
        .next()
        .map_or_else(|| "?".to_owned(), |first| first.to_uppercase().collect())
}

/// When `then_ms` was, in `format`, in the user's local time.
pub fn commit_date(then_ms: u64, now_ms: u64, utc_offset_ms: i64, format: DateFormat) -> String {
    let (year, month, day) = civil(local_day(then_ms, utc_offset_ms));
    let time = clock(then_ms, utc_offset_ms);
    match format {
        DateFormat::Relative => relative_time(then_ms, now_ms, utc_offset_ms),
        DateFormat::Absolute => {
            let month = MONTHS[usize::try_from(month - 1).unwrap_or(0)];
            format!("{day} {month} {year}, {time}")
        }
        DateFormat::Iso => format!("{year:04}-{month:02}-{day:02} {time}"),
    }
}

/// How long before `now_ms` `then_ms` was, as Zed's git panel says it
/// (`time_format`'s relative style): minutes and hours within a day,
/// then local days, weeks, months and years.
pub fn relative_time(then_ms: u64, now_ms: u64, utc_offset_ms: i64) -> String {
    const MINUTE: u64 = 60_000;
    let minutes = now_ms.saturating_sub(then_ms) / MINUTE;
    let hours = minutes / 60;
    match (minutes, hours) {
        (0, _) => return "Just now".to_owned(),
        (1, _) => return "1 minute ago".to_owned(),
        (2..=59, _) => return format!("{minutes} minutes ago"),
        (_, 1) => return "1 hour ago".to_owned(),
        (_, 2..=23) => return format!("{hours} hours ago"),
        _ => {}
    }
    let then = local_day(then_ms, utc_offset_ms);
    let now = local_day(now_ms, utc_offset_ms);
    let days = now - then;
    let weeks = days / 7;
    match (days, weeks) {
        (..=0, _) => return "Today".to_owned(),
        (1, _) => return "Yesterday".to_owned(),
        (2..=6, _) => return format!("{days} days ago"),
        (_, 1) => return "1 week ago".to_owned(),
        (_, 2..=4) => return format!("{weeks} weeks ago"),
        _ => {}
    }
    let (then_year, then_month, _) = civil(then);
    let (now_year, now_month, _) = civil(now);
    let months = (now_year - then_year) * 12 + now_month - then_month;
    match months {
        ..=1 => "1 month ago".to_owned(),
        2..=11 => format!("{months} months ago"),
        12..60 => {
            let (years, months) = (months / 12, months % 12);
            let year_unit = if years == 1 { "year" } else { "years" };
            match months {
                0 => format!("{years} {year_unit} ago"),
                1 => format!("{years} {year_unit}, 1 month ago"),
                _ => format!("{years} {year_unit}, {months} months ago"),
            }
        }
        _ => format!("{} years ago", (months + 6) / 12),
    }
}

/// Commits for the gallery and tests, as of `now_ms`: two local ones
/// (Claude's a minute ago, the user's two hours ago), then two a remote
/// has (the user's, and a colleague's three days ago).
pub fn fixture_commits(now_ms: u64) -> WireBranchCommits {
    const MINUTE: u64 = 60_000;
    let commit = |sha: &str, subject: &str, author, minutes: u64| WireHistoryCommit {
        sha: format!("{sha}{}", "0".repeat(33)),
        short_sha: sha.to_owned(),
        subject: subject.to_owned(),
        author,
        committed_at_ms: now_ms - minutes * MINUTE,
    };
    WireBranchCommits {
        local: vec![
            commit(
                "e7f0c21",
                "Remove unused formatRow import",
                WireCommitAuthor::Claude,
                1,
            ),
            commit(
                "8d2b771",
                "Wire limiter into /api/export",
                WireCommitAuthor::You,
                120,
            ),
        ],
        remote: vec![
            commit(
                "c19e0a4",
                "Add Redis-backed rate limiter",
                WireCommitAuthor::You,
                130,
            ),
            commit(
                "a03b9f2",
                "Pin the Redis client's version",
                WireCommitAuthor::Other {
                    name: "ada lovelace".into(),
                },
                3 * 24 * 60,
            ),
        ],
        more: false,
        user_name: None,
    }
}

#[cfg(test)]
mod tests {
    use oneiric_protocol::git::WireRepoStatus;

    use super::*;

    /// 2026-12-20 12:00 UTC.
    const NOON: u64 = 1_797_768_000_000;
    const HOUR: u64 = 3_600_000;
    const DAY: u64 = 24 * HOUR;

    fn repo(commits: Option<WireBranchCommits>) -> WireGitStatus {
        WireGitStatus::Repository(WireRepoStatus {
            branch: Some("oneiric/thread-4".into()),
            upstream: None,
            files: Vec::new(),
            omitted: 0,
            default_branch: Some("main".into()),
            has_remote: true,
            commits: commits.map(Box::new),
            commits_unavailable: None,
            last_commit: None,
        })
    }

    fn shape(rows: &[CommitRow]) -> Vec<String> {
        rows.iter()
            .map(|row| match row {
                CommitRow::Group(title) => format!("# {title}"),
                CommitRow::Commit(line) => line.short_sha.clone(),
                CommitRow::More(text) => text.clone(),
            })
            .collect()
    }

    fn lines(rows: Vec<CommitRow>) -> Vec<CommitLine> {
        rows.into_iter()
            .filter_map(|row| match row {
                CommitRow::Commit(line) => Some(line),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn local_commits_come_first_then_the_remotes() {
        let status = repo(Some(fixture_commits(NOON)));
        assert_eq!(
            shape(&rows(Some(&status), NOON, 0, DateFormat::Relative)),
            [
                "# Local", "e7f0c21", "8d2b771", "# Remote", "c19e0a4", "a03b9f2"
            ]
        );
    }

    #[test]
    fn a_group_with_no_commits_is_left_out() {
        let mut commits = fixture_commits(NOON);
        commits.local.clear();
        let status = repo(Some(commits));
        assert_eq!(
            shape(&rows(Some(&status), NOON, 0, DateFormat::Relative)),
            ["# Remote", "c19e0a4", "a03b9f2"]
        );
    }

    /// As Zed marks the commits ahead of the upstream.
    #[test]
    fn local_commits_carry_the_unpushed_arrow_when_there_is_a_remote() {
        let status = repo(Some(fixture_commits(NOON)));
        let lines = lines(rows(Some(&status), NOON, 0, DateFormat::Relative));
        let unpushed: Vec<bool> = lines.iter().map(|line| line.unpushed).collect();
        assert_eq!(unpushed, [true, true, false, false]);
        assert_eq!(lines[0].detail, "Contains Unpushed Changes — e7f0c21");
        assert_eq!(lines[2].detail, "c19e0a4");

        let WireGitStatus::Repository(mut no_remote) = status else {
            unreachable!()
        };
        no_remote.has_remote = false;
        let status = WireGitStatus::Repository(no_remote);
        assert!(
            lines_of(&status).iter().all(|line| !line.unpushed),
            "nowhere to push them"
        );
    }

    fn lines_of(status: &WireGitStatus) -> Vec<CommitLine> {
        lines(rows(Some(status), NOON, 0, DateFormat::Relative))
    }

    #[test]
    fn a_commit_says_who_made_it_and_when() {
        let lines = lines_of(&repo(Some(fixture_commits(NOON))));
        assert_eq!(lines[0].mark, AuthorMark::Claude);
        assert_eq!(
            (lines[0].who.as_str(), lines[0].date.as_str()),
            ("Claude", "1 minute ago")
        );
        assert_eq!(lines[1].mark, AuthorMark::Initial("Y".into()));
        assert_eq!(
            (lines[1].who.as_str(), lines[1].date.as_str()),
            ("You", "2 hours ago")
        );
        assert_eq!(lines[3].mark, AuthorMark::Initial("A".into()));
        assert_eq!(
            (lines[3].who.as_str(), lines[3].date.as_str()),
            ("ada lovelace", "3 days ago")
        );
        assert_eq!(lines[0].subject, "Remove unused formatRow import");
    }

    /// The user's own commits carry their name and initial, from git's
    /// `user.name`.
    #[test]
    fn your_commits_carry_your_name() {
        let mut commits = fixture_commits(NOON);
        commits.user_name = Some("eryk".into());
        let lines = lines_of(&repo(Some(commits)));
        assert_eq!(lines[1].who, "eryk");
        assert_eq!(lines[1].mark, AuthorMark::Initial("E".into()));
    }

    #[test]
    fn a_history_that_goes_on_says_how_much_is_shown() {
        let mut commits = fixture_commits(NOON);
        commits.more = true;
        let status = repo(Some(commits));
        assert_eq!(
            rows(Some(&status), NOON, 0, DateFormat::Relative).last(),
            Some(&CommitRow::More("Showing 4 commits".into()))
        );
    }

    /// Zed's relative style, word for word.
    #[test]
    fn ages_read_as_zed_says_them() {
        let age = |ago: u64| relative_time(NOON - ago, NOON, 0);
        assert_eq!(age(0), "Just now");
        assert_eq!(age(59_000), "Just now");
        assert_eq!(age(60_000), "1 minute ago");
        assert_eq!(age(59 * 60_000), "59 minutes ago");
        assert_eq!(age(HOUR), "1 hour ago");
        assert_eq!(age(11 * HOUR), "11 hours ago");
        assert_eq!(age(DAY), "Yesterday");
        assert_eq!(age(6 * DAY), "6 days ago");
        assert_eq!(age(7 * DAY), "1 week ago");
        assert_eq!(age(28 * DAY), "4 weeks ago");
        // 2026-10-20: two calendar months before 2026-12-20.
        assert_eq!(age(61 * DAY), "2 months ago");
        assert_eq!(age(365 * DAY), "1 year ago");
        assert_eq!(age(426 * DAY), "1 year, 2 months ago");
        assert_eq!(age(7 * 365 * DAY), "7 years ago");
        // A commit from a clock ahead of this one.
        assert_eq!(relative_time(NOON + HOUR, NOON, 0), "Just now");
    }

    #[test]
    fn a_commits_date_is_as_the_user_has_them_and_its_tooltips_is_absolute() {
        // 2026-12-23 13:05 UTC, an hour behind the user.
        let then = NOON + 3 * DAY + HOUR + 5 * 60_000;
        let date = |format| commit_date(then, then + 2 * HOUR, HOUR as i64, format);
        assert_eq!(date(DateFormat::Relative), "2 hours ago");
        assert_eq!(date(DateFormat::Absolute), "23 Dec 2026, 14:05");
        assert_eq!(date(DateFormat::Iso), "2026-12-23 14:05");
        // The user's day, not UTC's.
        let late = |format| commit_date(NOON + 12 * HOUR - 1, NOON, HOUR as i64, format);
        assert_eq!(late(DateFormat::Absolute), "21 Dec 2026, 00:59");
        assert_eq!(late(DateFormat::Iso), "2026-12-21 00:59");

        let status = repo(Some(fixture_commits(NOON)));
        for (format, first) in [
            (DateFormat::Relative, "1 minute ago"),
            (DateFormat::Iso, "2026-12-20 11:59"),
        ] {
            let line = lines(rows(Some(&status), NOON, 0, format)).remove(0);
            assert_eq!(line.date, first);
            assert_eq!(line.made_at, "20 Dec 2026, 11:59");
        }
    }

    #[test]
    fn past_a_day_the_days_fall_at_local_midnight() {
        // 2026-12-19 00:00 UTC: yesterday in UTC, but 23:00 the day
        // before an hour behind it.
        let then = NOON - 36 * HOUR;
        assert_eq!(relative_time(then, NOON, 0), "Yesterday");
        assert_eq!(relative_time(then, NOON, -(HOUR as i64)), "2 days ago");
    }

    #[test]
    fn with_nothing_to_list_the_tab_says_why() {
        let empty = |status: Option<&WireGitStatus>| match body(status) {
            CommitsBody::Empty(text) => text,
            CommitsBody::Commits => panic!("expected nothing to list"),
        };
        assert_eq!(empty(None), READING_LABEL);
        assert_eq!(empty(Some(&WireGitStatus::NoProject)), NO_PROJECT_LABEL);
        assert_eq!(
            empty(Some(&WireGitStatus::NotARepository)),
            NOT_A_REPOSITORY_LABEL
        );
        assert_eq!(empty(Some(&repo(None))), NO_COMMITS_LABEL);
        let WireGitStatus::Repository(mut failed) = repo(None) else {
            unreachable!()
        };
        failed.commits_unavailable = Some("fatal: bad object HEAD".into());
        assert_eq!(
            empty(Some(&WireGitStatus::Repository(failed))),
            "Failed to load commit history: fatal: bad object HEAD"
        );
        assert_eq!(
            body(Some(&repo(Some(fixture_commits(NOON))))),
            CommitsBody::Commits
        );
        assert!(rows(Some(&repo(None)), NOON, 0, DateFormat::Relative).is_empty());
    }
}
