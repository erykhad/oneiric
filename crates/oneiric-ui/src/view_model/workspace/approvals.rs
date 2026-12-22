//! The approval cards over the selected thread's composer: one per tool
//! call its agent waits for an answer to, as the daemon listed them on the
//! thread's row, in the words the design's "Approval" card has (the tool
//! and what it acts on, then what the agent says it does, then Deny,
//! Always allow when the agent offers it, and Allow; boards 12, 33 and
//! 34). [`cards`] works them out; it keeps nothing.

use oneiric_protocol::{WireAlwaysAllow, WireApproval, WireAsker, WireNewThread, WireRequestKind};

use crate::view_model::asker::AskerLine;

/// One approval card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalCard {
    /// What its answer names.
    pub request_id: String,
    /// The subagent that asks; none for the thread's own agent.
    pub asker: Option<AskerLine>,
    /// The tool (`Bash`, `Edit`).
    pub tool: String,
    /// What it acts on, on one line: a command or file, its first line
    /// and an ellipsis if it has more.
    pub subject: String,
    /// The titles of the threads it asks to create, when it asks for that;
    /// at most [`TITLES_SHOWN`], then how many more.
    pub threads: Vec<String>,
    /// What the agent says the call does, unless it says nothing the
    /// subject does not.
    pub detail: Option<String>,
    /// The button that allows it always, if the agent offers that.
    pub always: Option<AlwaysButton>,
    /// An answer to it is on its way: its buttons wait.
    pub answering: bool,
    /// Enter allows it and Esc denies it, while nothing is typed: the
    /// oldest one not answered.
    pub keys: bool,
}

/// The button that allows a call always: its label, then what the rule
/// covers in code type ("Always allow `pnpm add`"), or for edits a label
/// alone ("Allow all edits"); its tooltip says what choosing it does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlwaysButton {
    pub label: &'static str,
    pub rule: Option<String>,
    pub tooltip: String,
}

/// How many titles of threads to create a card lists.
const TITLES_SHOWN: usize = 8;

/// Under the threads a card asks about: what allowing them means.
const NEW_THREADS_DETAIL: &str = "Each works on its own and uses your Claude plan";

/// The titles a card lists for `threads`.
fn titles(threads: &[WireNewThread]) -> Vec<String> {
    let title = |thread: &WireNewThread| match thread.title.trim() {
        "" => one_line(&thread.task),
        title => title.to_owned(),
    };
    let mut titles: Vec<String> = threads.iter().take(TITLES_SHOWN).map(title).collect();
    if threads.len() > TITLES_SHOWN {
        titles.push(format!("and {} more", threads.len() - TITLES_SHOWN));
    }
    titles
}

/// What the button that allows always says.
pub const ALWAYS_ALLOW_LABEL: &str = "Always allow";
pub const ALLOW_ALL_EDITS_LABEL: &str = "Allow all edits";

impl AlwaysButton {
    /// The button for what `always` grants, in a thread of the project
    /// named `project` (`None`: a thread in no project, which runs in the
    /// home folder).
    fn new(always: &WireAlwaysAllow, project: Option<&str>) -> Self {
        match always {
            WireAlwaysAllow::Rules { label } => Self {
                label: ALWAYS_ALLOW_LABEL,
                rule: Some(label.clone()),
                tooltip: match project {
                    Some(project) => format!(
                        "Don’t ask again in {project} for {label}. Claude saves the rule in the project’s settings."
                    ),
                    None => format!(
                        "Don’t ask again in your home folder for {label}. Claude saves the rule in its settings there."
                    ),
                },
            },
            WireAlwaysAllow::AcceptEdits => Self {
                label: ALLOW_ALL_EDITS_LABEL,
                rule: None,
                tooltip:
                    "This thread switches to Accept edits: file edits go ahead, commands still ask."
                        .to_owned(),
            },
        }
    }
}

/// The cards for `approvals`, oldest first, of a thread in the project
/// named `project` (if any); `asker` words who asks, and `answering` says
/// which have an answer on its way.
pub(super) fn cards(
    approvals: &[WireApproval],
    project: Option<&str>,
    asker: impl Fn(&WireAsker) -> AskerLine,
    answering: impl Fn(&str) -> bool,
) -> Vec<ApprovalCard> {
    let mut keys = true;
    approvals
        .iter()
        // Questions and plans have cards of their own, in the conversation.
        .filter(|approval| {
            matches!(
                approval.kind,
                WireRequestKind::Tool | WireRequestKind::Threads { .. }
            )
        })
        .map(|approval| {
            let asked = match &approval.kind {
                WireRequestKind::Threads { threads } => threads.as_slice(),
                _ => &[],
            };
            let subject = match asked.len() {
                0 => one_line(&approval.subject),
                1 => "Create 1 thread".to_owned(),
                n => format!("Create {n} threads"),
            };
            let answering = answering(&approval.request_id);
            ApprovalCard {
                keys: !answering && std::mem::take(&mut keys),
                request_id: approval.request_id.clone(),
                asker: approval.asked_by.as_ref().map(&asker),
                tool: approval.tool.clone(),
                threads: titles(asked),
                detail: if asked.is_empty() {
                    approval
                        .description
                        .as_ref()
                        .map(|detail| detail.trim().to_owned())
                        .filter(|detail| !detail.is_empty() && *detail != subject)
                } else {
                    Some(NEW_THREADS_DETAIL.to_owned())
                },
                subject,
                always: approval
                    .always
                    .as_ref()
                    .map(|always| AlwaysButton::new(always, project)),
                answering,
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

    /// The cards, every asker's subagent being among the thread's tasks.
    fn cards(
        approvals: &[WireApproval],
        project: Option<&str>,
        answering: impl Fn(&str) -> bool,
    ) -> Vec<ApprovalCard> {
        let asker = |asker: &WireAsker| AskerLine::of(asker, |_| true);
        super::cards(approvals, project, asker, answering)
    }

    fn approval(id: &str, subject: &str, description: Option<&str>) -> WireApproval {
        WireApproval {
            asked_by: None,
            request_id: id.into(),
            tool: "Bash".into(),
            subject: subject.into(),
            description: description.map(Into::into),
            tool_call: None,
            kind: Default::default(),
            requested_at_ms: 0,
            always: None,
        }
    }

    #[test]
    fn a_card_shows_the_tool_what_it_acts_on_and_what_the_agent_says() {
        let cards = cards(
            &[approval("r1", "cargo test", Some("Run the tests"))],
            None,
            |_| false,
        );
        assert_eq!(
            cards,
            [ApprovalCard {
                request_id: "r1".into(),
                asker: None,
                tool: "Bash".into(),
                subject: "cargo test".into(),
                threads: Vec::new(),
                detail: Some("Run the tests".into()),
                always: None,
                answering: false,
                keys: true,
            }]
        );
    }

    /// Asked to create many threads, the card lists them by title.
    #[test]
    fn a_card_lists_the_threads_it_asks_to_create() {
        let asked = |count: usize| WireApproval {
            tool: "create_threads".into(),
            kind: WireRequestKind::Threads {
                threads: (1..=count)
                    .map(|n| WireNewThread {
                        // The second has no title.
                        title: if n == 2 {
                            " ".into()
                        } else {
                            format!("Thread {n}")
                        },
                        task: format!("Do {n}\nin full"),
                    })
                    .collect(),
            },
            ..approval("t1", "Thread 1, Thread 2", None)
        };
        let card = cards(&[asked(5)], None, |_| false).remove(0);
        assert_eq!(card.subject, "Create 5 threads");
        assert_eq!(
            card.threads,
            ["Thread 1", "Do 2 …", "Thread 3", "Thread 4", "Thread 5"]
        );
        assert_eq!(card.detail.as_deref(), Some(NEW_THREADS_DETAIL));
        assert!(card.keys && card.always.is_none());
        let many = cards(&[asked(20)], None, |_| false).remove(0);
        assert_eq!(many.threads.len(), 9);
        assert_eq!(many.threads[8], "and 12 more");
    }

    /// A subagent's request says whose it is; the thread's own agent's
    /// says nothing more.
    #[test]
    fn a_card_says_which_subagent_asks() {
        let asked = WireApproval {
            asked_by: Some(WireAsker {
                agent_id: "a1".into(),
                agent_type: Some("Explore".into()),
                description: Some("Audit routes/reports".into()),
                workflow: None,
            }),
            ..approval("r2", "ls", None)
        };
        let cards = cards(&[approval("r1", "ls", None), asked], None, |_| false);
        assert_eq!(cards[0].asker, None);
        let asker = cards[1].asker.as_ref().unwrap();
        assert_eq!(asker.name, "Explore subagent");
        assert_eq!(asker.opens.as_deref(), Some("a1"));
    }

    #[test]
    fn a_command_of_several_lines_shows_its_first() {
        let cards = cards(
            &[approval("r1", "cd app\ncargo test\n", None)],
            None,
            |_| false,
        );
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
            None,
            |id| id == "r2",
        );
        assert_eq!(cards[0].detail, None);
        assert_eq!(cards[1].detail, None);
        assert!(!cards[0].answering);
        assert_eq!((cards[0].keys, cards[1].keys), (true, false));
        assert!(cards[1].answering);
    }

    #[test]
    fn always_allow_names_the_rule_claude_keeps_or_says_edits_go_ahead() {
        let offering = |always| WireApproval {
            always: Some(always),
            ..approval("r1", "pnpm add ioredis", None)
        };
        let rule = WireAlwaysAllow::Rules {
            label: "pnpm add".into(),
        };
        assert_eq!(
            cards(&[offering(rule.clone())], Some("api-server"), |_| false)[0].always,
            Some(AlwaysButton {
                label: "Always allow",
                rule: Some("pnpm add".into()),
                tooltip: "Don’t ask again in api-server for pnpm add. Claude saves the rule in the project’s settings."
                    .into(),
            })
        );
        assert_eq!(
            cards(&[offering(rule)], None, |_| false)[0]
                .always
                .as_ref()
                .map(|always| always.tooltip.as_str()),
            Some(
                "Don’t ask again in your home folder for pnpm add. Claude saves the rule in its settings there."
            )
        );
        assert_eq!(
            cards(&[offering(WireAlwaysAllow::AcceptEdits)], None, |_| false)[0].always,
            Some(AlwaysButton {
                label: "Allow all edits",
                rule: None,
                tooltip:
                    "This thread switches to Accept edits: file edits go ahead, commands still ask."
                        .into(),
            })
        );
        // Nothing offered, no button.
        assert_eq!(
            cards(&[approval("r1", "rm -rf build", None)], None, |_| false)[0].always,
            None
        );
    }
}
