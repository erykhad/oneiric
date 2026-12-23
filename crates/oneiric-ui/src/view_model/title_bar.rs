//! What the title bar shows of the thread besides its title, and the
//! client preferences about it (ADR 0006).
//!
//! After the title come the worktree the thread works in and the branch
//! checked out there, as Zed's title bar has them
//! (`render_worktree_and_branch`), as labels: a thread's worktree and
//! branch are not chosen there. [`super::WorkspaceModel::checkout`] makes
//! them of the thread and its git status.

use oneiric_protocol::git::WireRepoStatus;
use serde::{Deserialize, Serialize};

use super::changes::DETACHED_LABEL;
use super::preferences::{PreferenceControl, PreferenceGroup, PreferenceRow, choices, row};

/// Every preference about the title bar, as this app keeps them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TitleBarPreferences {
    pub account_button: AccountButton,
    pub show_worktree_name: bool,
    pub show_branch_name: bool,
}

impl Default for TitleBarPreferences {
    fn default() -> Self {
        Self {
            account_button: AccountButton::Avatar,
            show_worktree_name: true,
            show_branch_name: true,
        }
    }
}

choices! {
    /// What the button that opens the account menu looks like.
    AccountButton {
        /// The user's initial.
        Avatar,
        /// Zed's user menu: a small chevron.
        Chevron,
    }
}

impl PreferenceGroup for TitleBarPreferences {
    const PREFIX: &'static str = "titleBar.";
    const ROWS: &'static [PreferenceRow] = &[
        row(
            "titleBar.accountButton",
            "Account button",
            "What opens the account menu: your initial, or a small chevron.",
            PreferenceControl::Menu(&[("avatar", "Avatar"), ("chevron", "Chevron")]),
        ),
        row(
            "titleBar.showWorktreeName",
            "Show worktree name",
            "After the thread’s title. “main” is the project’s own folder.",
            PreferenceControl::Switch,
        ),
        row(
            "titleBar.showBranchName",
            "Show branch name",
            "The branch checked out where the thread works.",
            PreferenceControl::Switch,
        ),
    ];
}

/// The worktree a thread in its project's own folder works in, as Zed
/// calls it.
pub const MAIN_WORKTREE: &str = "main";
/// The most characters of a name shown: Zed's `MAX_BRANCH_NAME_LENGTH`.
const MAX_NAME_LENGTH: usize = 40;
/// Of a commit's hash: Zed's `MAX_SHORT_SHA_LENGTH`.
const MAX_SHA_LENGTH: usize = 8;

/// Where the thread shown works, after its title; never both `None`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checkout {
    pub worktree: Option<CheckoutLabel>,
    pub branch: Option<CheckoutLabel>,
}

/// One of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckoutLabel {
    /// Its name, cut short if it is long.
    pub text: String,
    /// Which it is, in full.
    pub tooltip: String,
}

impl Checkout {
    /// What `preferences` show of a thread working in `folder` of the
    /// repository in state `repo`: `own_worktree` says whether that is a
    /// worktree of its own, named by its folder, or the project's.
    pub(super) fn new(
        folder: &str,
        own_worktree: bool,
        repo: &WireRepoStatus,
        preferences: &TitleBarPreferences,
    ) -> Option<Self> {
        let name = if own_worktree {
            folder_name(folder)
        } else {
            MAIN_WORKTREE
        };
        let worktree = preferences.show_worktree_name.then(|| CheckoutLabel {
            text: cut_short(name),
            tooltip: format!("Worktree: {folder}"),
        });
        let branch = preferences.show_branch_name.then(|| branch_label(repo));
        (worktree.is_some() || branch.is_some()).then_some(Self { worktree, branch })
    }
}

/// The branch checked out, or the commit while the head is detached.
fn branch_label(repo: &WireRepoStatus) -> CheckoutLabel {
    match (&repo.branch, &repo.last_commit) {
        (Some(branch), _) => CheckoutLabel {
            text: cut_short(branch),
            tooltip: format!("Branch: {branch}"),
        },
        (None, Some(commit)) => {
            let sha: String = commit.sha.chars().take(MAX_SHA_LENGTH).collect();
            CheckoutLabel {
                tooltip: format!("{DETACHED_LABEL} at {sha}"),
                text: sha,
            }
        }
        (None, None) => CheckoutLabel {
            text: DETACHED_LABEL.to_owned(),
            tooltip: DETACHED_LABEL.to_owned(),
        },
    }
}

/// The name of the folder at `path`, a path on the daemon's machine, which
/// may not spell them as this one does.
fn folder_name(path: &str) -> &str {
    let path = path.trim_end_matches(['/', '\\']);
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// As Zed's `truncate_and_trailoff`.
fn cut_short(name: &str) -> String {
    match name.char_indices().nth(MAX_NAME_LENGTH) {
        Some((end, _)) => format!("{}…", &name[..end]),
        None => name.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use oneiric_protocol::git::WireGitStatus;

    use super::*;
    use crate::view_model::changes::fixture_status;
    use crate::view_model::preferences::assert_rows_change_every_field;

    const FOLDER: &str = r"C:\oneiric\worktrees\app\thread-4";

    fn repo(branch: Option<&str>) -> WireRepoStatus {
        let WireGitStatus::Repository(mut repo) = fixture_status() else {
            unreachable!()
        };
        repo.branch = branch.map(Into::into);
        repo
    }

    fn shown(checkout: &Option<Checkout>) -> (Option<&str>, Option<&str>) {
        checkout.as_ref().map_or((None, None), |checkout| {
            (
                checkout.worktree.as_ref().map(|label| &*label.text),
                checkout.branch.as_ref().map(|label| &*label.text),
            )
        })
    }

    #[test]
    fn each_preference_has_a_row_that_can_change_it() {
        assert_rows_change_every_field::<TitleBarPreferences>();
    }

    #[test]
    fn a_worktree_is_called_by_its_folder_and_the_projects_main() {
        let all = TitleBarPreferences::default();
        let repo = repo(Some("eng-412"));
        let own = Checkout::new(FOLDER, true, &repo, &all);
        assert_eq!(shown(&own), (Some("thread-4"), Some("eng-412")));
        let own = own.unwrap();
        assert_eq!(own.worktree.unwrap().tooltip, format!("Worktree: {FOLDER}"));
        assert_eq!(own.branch.unwrap().tooltip, "Branch: eng-412");
        let main = Checkout::new("/home/ada/app/", false, &repo, &all);
        assert_eq!(shown(&main), (Some("main"), Some("eng-412")));
        assert_eq!(folder_name("/srv/worktrees/thread-9/"), "thread-9");
    }

    #[test]
    fn each_is_left_out_when_it_is_not_wanted() {
        let repo = repo(Some("eng-412"));
        let show = |show_worktree_name, show_branch_name| {
            let preferences = TitleBarPreferences {
                show_worktree_name,
                show_branch_name,
                ..TitleBarPreferences::default()
            };
            Checkout::new(FOLDER, true, &repo, &preferences)
        };
        assert_eq!(shown(&show(true, false)), (Some("thread-4"), None));
        assert_eq!(shown(&show(false, true)), (None, Some("eng-412")));
        assert_eq!(show(false, false), None);
    }

    #[test]
    fn a_long_name_is_cut_short_and_its_tooltip_is_not() {
        let long = "é".repeat(41);
        let label = branch_label(&repo(Some(&long)));
        assert_eq!(label.text, format!("{}…", "é".repeat(40)));
        assert_eq!(label.tooltip, format!("Branch: {long}"));
        assert_eq!(cut_short(&"é".repeat(40)), "é".repeat(40));
    }

    #[test]
    fn a_detached_head_shows_its_commit() {
        let mut detached = repo(None);
        detached.last_commit = Some(oneiric_protocol::git::WireCommit {
            sha: "e7f0c21ab99".into(),
            subject: "Remove an import".into(),
            has_parent: true,
        });
        let label = branch_label(&detached);
        assert_eq!(label.text, "e7f0c21a");
        assert_eq!(label.tooltip, "Detached HEAD at e7f0c21a");
        detached.last_commit = None;
        assert_eq!(branch_label(&detached).text, "Detached HEAD");
    }
}
