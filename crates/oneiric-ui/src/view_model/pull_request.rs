//! What a thread's pull request looks like where it shows (ADR 0018; the
//! design canvas's Git & GitHub page): in the sidebar row's meta after the
//! thread's age ("#31", "CI failing", "Merged #26"), and on the Changes
//! tab's branch row beside the branch ("#31 ✓"). The daemon reads the
//! pull request through the user's `gh`; this only words it.

use oneiric_protocol::github::{
    WireChecks, WirePullRequest, WirePullRequestState, WireReviewDecision,
};

use crate::view_model::Tone;

/// A pull request in a few words, in a tone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestLabel {
    pub label: String,
    pub tone: Tone,
}

impl PullRequestLabel {
    fn new(label: impl Into<String>, tone: Tone) -> Self {
        Self {
            label: label.into(),
            tone,
        }
    }
}

/// What a thread's row says of its pull request when the thread is idle:
/// what needs the user first (failing checks, changes asked for), else
/// its number, or that it merged. A closed one that did not merge says
/// nothing: the branch has no pull request to follow any more.
pub fn row_label(pull: &WirePullRequest) -> Option<PullRequestLabel> {
    let number = pull.number;
    Some(match pull.state {
        WirePullRequestState::Merged => {
            PullRequestLabel::new(format!("Merged #{number}"), Tone::Merged)
        }
        WirePullRequestState::Closed => return None,
        WirePullRequestState::Open | WirePullRequestState::Draft
            if pull.checks == Some(WireChecks::Failing) =>
        {
            PullRequestLabel::new("CI failing", Tone::Error)
        }
        WirePullRequestState::Open | WirePullRequestState::Draft
            if pull.review == Some(WireReviewDecision::ChangesRequested) =>
        {
            PullRequestLabel::new("Changes requested", Tone::Warning)
        }
        WirePullRequestState::Draft => {
            PullRequestLabel::new(format!("Draft #{number}"), Tone::Info)
        }
        WirePullRequestState::Open => PullRequestLabel::new(format!("#{number}"), Tone::Success),
    })
}

/// What the branch row says beside the branch: the number, with a check
/// once it is approved and its checks pass (board 2's "#31 ✓", ready to
/// merge), a cross while they fail, and its state when it is not open.
pub fn branch_label(pull: &WirePullRequest) -> PullRequestLabel {
    let number = pull.number;
    match pull.state {
        WirePullRequestState::Merged => {
            PullRequestLabel::new(format!("#{number} merged"), Tone::Merged)
        }
        WirePullRequestState::Closed => {
            PullRequestLabel::new(format!("#{number} closed"), Tone::Deleted)
        }
        WirePullRequestState::Draft => {
            PullRequestLabel::new(format!("#{number} draft"), Tone::Info)
        }
        WirePullRequestState::Open => match (pull.checks, pull.review) {
            (Some(WireChecks::Failing), _) => {
                PullRequestLabel::new(format!("#{number} ✗"), Tone::Error)
            }
            (Some(WireChecks::Passing) | None, Some(WireReviewDecision::Approved)) => {
                PullRequestLabel::new(format!("#{number} ✓"), Tone::Success)
            }
            _ => PullRequestLabel::new(format!("#{number}"), Tone::Success),
        },
    }
}

/// What a tooltip or an accessible name says of it: its number and title.
pub fn describe(pull: &WirePullRequest) -> String {
    let state = match pull.state {
        WirePullRequestState::Open => "open",
        WirePullRequestState::Draft => "draft",
        WirePullRequestState::Merged => "merged",
        WirePullRequestState::Closed => "closed",
    };
    format!(
        "Pull request #{} ({state}) into {}: {}",
        pull.number, pull.base_branch, pull.title
    )
}

#[cfg(test)]
pub(crate) fn fixture(
    number: u64,
    state: WirePullRequestState,
    checks: Option<WireChecks>,
    review: Option<WireReviewDecision>,
) -> WirePullRequest {
    WirePullRequest {
        number,
        title: format!("PR {number}"),
        url: format!("https://github.com/octo/app/pull/{number}"),
        state,
        review,
        checks,
        base_branch: "main".into(),
        head_branch: "eng-412".into(),
        merge_state: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn label(text: &str, tone: Tone) -> Option<PullRequestLabel> {
        Some(PullRequestLabel::new(text, tone))
    }

    /// The canvas's sidebar: "#31", "CI failing", "Merged #26".
    #[test]
    fn a_rows_meta_says_what_needs_the_user_first() {
        use WirePullRequestState::*;
        let open = fixture(31, Open, Some(WireChecks::Passing), None);
        assert_eq!(row_label(&open), label("#31", Tone::Success));
        let failing = fixture(31, Open, Some(WireChecks::Failing), None);
        assert_eq!(row_label(&failing), label("CI failing", Tone::Error));
        let merged = fixture(26, Merged, Some(WireChecks::Passing), None);
        assert_eq!(row_label(&merged), label("Merged #26", Tone::Merged));
        let changes = fixture(
            31,
            Open,
            Some(WireChecks::Pending),
            Some(WireReviewDecision::ChangesRequested),
        );
        assert_eq!(
            row_label(&changes),
            label("Changes requested", Tone::Warning)
        );
        assert_eq!(
            row_label(&fixture(34, Draft, None, None)),
            label("Draft #34", Tone::Info)
        );
        assert_eq!(row_label(&fixture(27, Closed, None, None)), None);
    }

    #[test]
    fn the_branch_row_gives_the_number_and_whether_it_is_ready() {
        use WirePullRequestState::*;
        let branch = |pull: WirePullRequest| branch_label(&pull).label;
        assert_eq!(
            branch(fixture(
                31,
                Open,
                Some(WireChecks::Passing),
                Some(WireReviewDecision::Approved)
            )),
            "#31 ✓"
        );
        assert_eq!(
            branch(fixture(31, Open, Some(WireChecks::Pending), None)),
            "#31"
        );
        assert_eq!(
            branch(fixture(
                31,
                Open,
                Some(WireChecks::Failing),
                Some(WireReviewDecision::Approved)
            )),
            "#31 ✗"
        );
        assert_eq!(branch(fixture(26, Merged, None, None)), "#26 merged");
        assert_eq!(branch(fixture(27, Closed, None, None)), "#27 closed");
        assert_eq!(branch(fixture(34, Draft, None, None)), "#34 draft");
        assert_eq!(
            describe(&fixture(31, Open, None, None)),
            "Pull request #31 (open) into main: PR 31"
        );
    }
}
