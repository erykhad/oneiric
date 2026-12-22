//! What a thread's own worktree starts from (ADR 0022): the checkout's
//! current commit, the latest of the default branch or another base
//! branch, an existing branch, an open pull request's head, or an issue
//! ([`StartFrom`]); and the branch it works on, which the thread makes
//! unless it checks out one that exists ([`StartFrom::branch`]). And the
//! issue a thread in its project's own checkout starts from
//! ([`IssueRef`]).

use crate::ThreadId;

/// Where a thread's worktree starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartFrom {
    /// The checkout's current commit, on a new branch: ADR 0014's, and
    /// what every worktree asked for before ADR 0022 started from.
    CurrentCommit,
    /// The commit `id`, on a new branch: where the agent that asked for the
    /// thread works (ADR 0026).
    Commit { id: String },
    /// The default branch's latest commit, fetched from `origin` first, on
    /// a new branch.
    DefaultBranch,
    /// The latest commit of the branch `name`, on a new branch: `origin`'s
    /// if it has one, fetched first, unless the local one has commits of
    /// its own.
    BaseBranch { name: String },
    /// The existing branch `name`, checked out as it is: the local one,
    /// else `origin`'s, which it then tracks.
    Branch { name: String },
    /// Open pull request `number`, whose head is the branch `branch` of
    /// `origin`: fetched and checked out tracking it, so a push updates
    /// the pull request.
    PullRequest { number: u64, branch: String },
    /// Issue `number`, titled `title`, on a new branch named after it: from
    /// the branch `base` as [`StartFrom::BaseBranch`], or the default
    /// branch's latest when it is `None`. With `seed`, the issue is put in
    /// the thread's first message.
    Issue {
        number: u64,
        title: String,
        seed: bool,
        base: Option<String>,
    },
}

/// An issue of a project's repository, as the user picked it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueRef {
    pub number: u64,
    pub title: String,
}

impl IssueRef {
    /// What goes before the first message when the issue itself could not
    /// be read: its number and title, for the agent to read it by.
    pub fn named(&self) -> String {
        format!("Issue #{}: {}", self.number, self.title.trim())
    }
}

impl StartFrom {
    /// The branch thread `thread_id`'s worktree works on: the one it
    /// checks out, or the new one it makes (`oneiric/thread-<id>`, or
    /// one named after the issue).
    pub fn branch(&self, thread_id: ThreadId) -> String {
        match self {
            Self::CurrentCommit
            | Self::Commit { .. }
            | Self::DefaultBranch
            | Self::BaseBranch { .. } => crate::thread_branch(thread_id),
            Self::Branch { name } => name.trim().to_owned(),
            Self::PullRequest { branch, .. } => branch.trim().to_owned(),
            Self::Issue { number, title, .. } => issue_branch(*number, title),
        }
    }

    /// Whether it names every branch it needs: the one it checks out, and
    /// the one it starts from.
    pub fn is_named(&self) -> bool {
        match self {
            Self::CurrentCommit | Self::DefaultBranch | Self::Issue { base: None, .. } => true,
            Self::Commit { id: name }
            | Self::BaseBranch { name }
            | Self::Branch { name }
            | Self::PullRequest { branch: name, .. }
            | Self::Issue {
                base: Some(name), ..
            } => !name.trim().is_empty(),
        }
    }

    /// Whether the thread makes its branch, so deleting the thread
    /// deletes it too; a branch it checked out was there before it, and
    /// stays.
    pub fn makes_branch(&self) -> bool {
        !matches!(self, Self::Branch { .. } | Self::PullRequest { .. })
    }
}

/// The most characters of an issue's title its branch takes.
const ISSUE_SLUG_MAX: usize = 32;

/// The branch for issue `number`: its number, then its title's words in
/// lower case joined by `-` (`gh issue develop`'s form), the title cut at
/// a word within [`ISSUE_SLUG_MAX`] characters. Only ASCII letters and
/// digits are kept, so the name is valid for git everywhere.
pub fn issue_branch(number: u64, title: &str) -> String {
    let mut slug = String::new();
    for word in title
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
    {
        let word = word.to_ascii_lowercase();
        let grown = if slug.is_empty() {
            word.len()
        } else {
            slug.len() + 1 + word.len()
        };
        if grown > ISSUE_SLUG_MAX {
            if slug.is_empty() {
                slug.push_str(&word[..ISSUE_SLUG_MAX]);
            }
            break;
        }
        if !slug.is_empty() {
            slug.push('-');
        }
        slug.push_str(&word);
    }
    if slug.is_empty() {
        number.to_string()
    } else {
        format!("{number}-{slug}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_issues_branch_is_its_number_and_title_in_words() {
        assert_eq!(
            issue_branch(418, "CSV export breaks on emoji"),
            "418-csv-export-breaks-on-emoji"
        );
        assert_eq!(
            issue_branch(140, "Docs: rate limits for /api/export"),
            "140-docs-rate-limits-for-api-export"
        );
    }

    #[test]
    fn a_long_title_is_cut_at_a_word_and_odd_ones_still_name_a_branch() {
        assert_eq!(
            issue_branch(
                7,
                "Retry failed exports with exponential backoff and jitter"
            ),
            "7-retry-failed-exports-with"
        );
        assert_eq!(issue_branch(9, "🎉 ünïcode ~^:? only"), "9-n-code-only");
        assert_eq!(issue_branch(9, "🎉"), "9");
        assert_eq!(
            issue_branch(3, &"a".repeat(40)),
            format!("3-{}", "a".repeat(32))
        );
    }

    #[test]
    fn a_thread_makes_its_branch_unless_it_checks_one_out() {
        let thread = ThreadId::new(4);
        let issue = StartFrom::Issue {
            number: 418,
            title: "CSV export breaks on emoji".into(),
            seed: true,
            base: None,
        };
        let pull = StartFrom::PullRequest {
            number: 131,
            branch: "eng-412-rate-limit".into(),
        };
        let branch = StartFrom::Branch {
            name: " feature/x ".into(),
        };
        assert_eq!(StartFrom::DefaultBranch.branch(thread), "oneiric/thread-4");
        assert_eq!(StartFrom::CurrentCommit.branch(thread), "oneiric/thread-4");
        assert_eq!(issue.branch(thread), "418-csv-export-breaks-on-emoji");
        assert_eq!(pull.branch(thread), "eng-412-rate-limit");
        assert_eq!(branch.branch(thread), "feature/x");
        let based = StartFrom::BaseBranch {
            name: "release/2".into(),
        };
        assert_eq!(based.branch(thread), "oneiric/thread-4");
        assert!(based.makes_branch(), "it starts from it, on its own");
        assert!(StartFrom::DefaultBranch.makes_branch() && issue.makes_branch());
        assert!(!pull.makes_branch() && !branch.makes_branch());
    }
}
