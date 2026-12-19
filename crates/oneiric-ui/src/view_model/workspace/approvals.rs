//! The approval cards over the selected thread's composer: one per tool
//! call its agent waits for an answer to, as the daemon listed them on the
//! thread's row, in the words the design's "Approval" card has (the tool
//! and what it acts on, then what the agent says it does, then Deny and
//! Allow). [`cards`] works them out; it keeps nothing.

use oneiric_protocol::WireApproval;

/// One approval card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalCard {
    /// What its answer names.
    pub request_id: String,
    /// The tool (`Bash`, `Edit`).
    pub tool: String,
    /// What it acts on, on one line: a command or file, its first line
    /// and an ellipsis if it has more.
    pub subject: String,
    /// What the agent says the call does, unless it says nothing the
    /// subject does not.
    pub detail: Option<String>,
    /// An answer to it is on its way: its buttons wait.
    pub answering: bool,
}

/// The cards for `approvals`, oldest first; `answering` says which have an
/// answer on its way.
pub(super) fn cards(
    approvals: &[WireApproval],
    answering: impl Fn(&str) -> bool,
) -> Vec<ApprovalCard> {
    approvals
        .iter()
        // Questions and plans have cards of their own, in the conversation.
        .filter(|approval| approval.kind.is_tool())
        .map(|approval| {
            let subject = one_line(&approval.subject);
            ApprovalCard {
                request_id: approval.request_id.clone(),
                tool: approval.tool.clone(),
                detail: approval
                    .description
                    .as_ref()
                    .map(|detail| detail.trim().to_owned())
                    .filter(|detail| !detail.is_empty() && *detail != subject),
                subject,
                answering: answering(&approval.request_id),
            }
        })
        .collect()
}

/// `text`'s first non-empty line, with an ellipsis if more follows.
fn one_line(text: &str) -> String {
    let mut lines = text.trim().lines();
    let first = lines.next().unwrap_or_default().trim_end();
    if lines.next().is_some() {
        format!("{first} …")
    } else {
        first.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approval(id: &str, subject: &str, description: Option<&str>) -> WireApproval {
        WireApproval {
            request_id: id.into(),
            tool: "Bash".into(),
            subject: subject.into(),
            description: description.map(Into::into),
            tool_call: None,
            kind: Default::default(),
            requested_at_ms: 0,
        }
    }

    #[test]
    fn a_card_shows_the_tool_what_it_acts_on_and_what_the_agent_says() {
        let cards = cards(
            &[approval("r1", "cargo test", Some("Run the tests"))],
            |_| false,
        );
        assert_eq!(
            cards,
            [ApprovalCard {
                request_id: "r1".into(),
                tool: "Bash".into(),
                subject: "cargo test".into(),
                detail: Some("Run the tests".into()),
                answering: false,
            }]
        );
    }

    #[test]
    fn a_command_of_several_lines_shows_its_first() {
        let cards = cards(&[approval("r1", "cd app\ncargo test\n", None)], |_| false);
        assert_eq!(cards[0].subject, "cd app …");
        assert_eq!(cards[0].detail, None);
    }

    #[test]
    fn a_description_that_says_nothing_more_is_left_out() {
        let cards = cards(
            &[
                approval("r1", "hello.txt", Some("hello.txt")),
                approval("r2", "ls", Some("  ")),
            ],
            |id| id == "r2",
        );
        assert_eq!(cards[0].detail, None);
        assert_eq!(cards[1].detail, None);
        assert!(!cards[0].answering);
        assert!(cards[1].answering);
    }
}
