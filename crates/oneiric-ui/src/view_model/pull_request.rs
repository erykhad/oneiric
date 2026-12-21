//! What a thread's pull request looks like where it shows (ADR 0020; the
//! design canvas's Git & GitHub page): in the sidebar row's meta after the
//! thread's age ("#31", "CI failing", "#26" in the merged tone). The daemon
//! reads the pull request through the user's `gh`; this only words it.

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
/// its number, in the merged tone once it merged. A closed one that did
/// not merge says nothing: the branch has no pull request to follow any
/// more.
pub fn row_label(pull: &WirePullRequest) -> Option<PullRequestLabel> {
    let number = pull.number;
    Some(match pull.state {
        WirePullRequestState::Merged => PullRequestLabel::new(format!("#{number}"), Tone::Merged),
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn label(text: &str, tone: Tone) -> Option<PullRequestLabel> {
        Some(PullRequestLabel::new(text, tone))
    }

    /// The canvas's sidebar: "#31", "CI failing", "#26" merged.
    #[test]
    fn a_rows_meta_says_what_needs_the_user_first() {
        use WirePullRequestState::*;
        let open = fixture(31, Open, Some(WireChecks::Passing), None);
        assert_eq!(row_label(&open), label("#31", Tone::Success));
        let failing = fixture(31, Open, Some(WireChecks::Failing), None);
        assert_eq!(row_label(&failing), label("CI failing", Tone::Error));
        let merged = fixture(26, Merged, Some(WireChecks::Passing), None);
        assert_eq!(row_label(&merged), label("#26", Tone::Merged));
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
}
