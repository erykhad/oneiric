//! The approval cards over the selected thread's composer: one per tool
//! call its agent waits for an answer to, as the daemon listed them on the
//! thread's row, in the words the design's "Approval" card has (the tool
//! and what it acts on, then what the agent says it does, then Deny,
//! Always allow when the agent offers it, and Allow; boards 12, 33 and
//! 34). [`cards`] works them out; it keeps nothing.

use std::collections::HashSet;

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
    /// The threads it asks to create, when it asks for that: the first
    /// [`THREADS_SHOWN`] until the user wants them all.
    pub threads: Vec<AskedThread>,
    /// How many more there are.
    pub more: Option<usize>,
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

/// A thread a card asks to create: a line that opens to its task, so the
/// user can see what they allow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskedThread {
    pub title: String,
    /// What the agent said of where it works and what it runs
    /// ("worktree · haiku").
    pub meta: Option<String>,
    pub task: String,
    pub open: bool,
}

/// What the user opened on the cards that ask to create threads.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Opened(HashSet<(String, Option<usize>)>);

impl Opened {
    /// Open or close the task of request `request_id`'s thread `index`, or
    /// list all its threads (`None`).
    pub(super) fn toggle(&mut self, request_id: &str, index: Option<usize>) {
        let key = (request_id.to_owned(), index);
        if !self.0.remove(&key) {
            self.0.insert(key);
        }
    }

    fn has(&self, request_id: &str, index: Option<usize>) -> bool {
        self.0.contains(&(request_id.to_owned(), index))
    }
}

/// How many threads to create a card lists at first.
const THREADS_SHOWN: usize = 8;

/// Under the threads a card asks about: what allowing them means.
const NEW_THREADS_DETAIL: &str = "Each works on its own and uses your Claude plan";

/// The lines a card has for `threads`, and how many it leaves out.
fn asked_threads(
    request_id: &str,
    threads: &[WireNewThread],
    opened: &Opened,
) -> (Vec<AskedThread>, Option<usize>) {
    let shown = if opened.has(request_id, None) {
        threads.len()
    } else {
        THREADS_SHOWN.min(threads.len())
    };
    let line = |(index, thread): (usize, &WireNewThread)| {
        let place = thread.worktree.map(|own| match own {
            true => "worktree".to_owned(),
            false => "project folder".to_owned(),
        });
        let meta: Vec<String> = place.into_iter().chain(thread.model.clone()).collect();
        AskedThread {
            title: match thread.title.trim() {
                "" => one_line(&thread.task),
                title => title.to_owned(),
            },
            meta: (!meta.is_empty()).then(|| meta.join(" · ")),
            task: thread.task.trim().to_owned(),
            open: opened.has(request_id, Some(index)),
        }
    };
    let lines = threads.iter().take(shown).enumerate().map(line).collect();
    let more = threads.len() - shown;
    (lines, (more > 0).then_some(more))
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
/// which have an answer on its way; `opened`, what the user opened.
pub(super) fn cards(
    approvals: &[WireApproval],
    project: Option<&str>,
    asker: impl Fn(&WireAsker) -> AskerLine,
    answering: impl Fn(&str) -> bool,
    opened: &Opened,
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
            let (threads, more) = asked_threads(&approval.request_id, asked, opened);
            ApprovalCard {
                keys: !answering && std::mem::take(&mut keys),
                request_id: approval.request_id.clone(),
                asker: approval.asked_by.as_ref().map(&asker),
                tool: approval.tool.clone(),
                threads,
                more,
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
pub(in crate::view_model) fn one_line(text: &str) -> String {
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
        super::cards(approvals, project, asker, answering, &Opened::default())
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
                more: None,
                detail: Some("Run the tests".into()),
                always: None,
                answering: false,
                keys: true,
            }]
        );
    }

    fn asks_for(count: usize) -> WireApproval {
        WireApproval {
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
                        worktree: (n == 3).then_some(true),
                        model: (n == 3).then(|| "haiku".into()),
                    })
                    .collect(),
            },
            ..approval("t1", "Thread 1, Thread 2", None)
        }
    }

    /// Asked to create many threads, the card lists them by title, with
    /// what the agent said of each.
    #[test]
    fn a_card_lists_the_threads_it_asks_to_create() {
        let card = cards(&[asks_for(5)], None, |_| false).remove(0);
        assert_eq!(card.subject, "Create 5 threads");
        let titles: Vec<_> = card.threads.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(
            titles,
            ["Thread 1", "Do 2 …", "Thread 3", "Thread 4", "Thread 5"]
        );
        assert_eq!(card.threads[0].meta, None);
        assert_eq!(card.threads[2].meta.as_deref(), Some("worktree · haiku"));
        assert_eq!(card.more, None);
        assert_eq!(card.detail.as_deref(), Some(NEW_THREADS_DETAIL));
        assert!(card.keys && card.always.is_none());
    }

    /// Nothing the user allows is out of their reach: each opens to its
    /// task, and the ones left out can be listed.
    #[test]
    fn every_thread_a_card_asks_for_can_be_read() {
        let mut opened = Opened::default();
        let card = |opened: &Opened| {
            let asker = |asker: &WireAsker| AskerLine::of(asker, |_| true);
            super::cards(&[asks_for(20)], None, asker, |_| false, opened).remove(0)
        };
        let first = card(&opened);
        assert_eq!((first.threads.len(), first.more), (8, Some(12)));
        assert!(first.threads.iter().all(|thread| !thread.open));

        opened.toggle("t1", None);
        opened.toggle("t1", Some(19));
        let all = card(&opened);
        assert_eq!((all.threads.len(), all.more), (20, None));
        assert!(all.threads[19].open && !all.threads[18].open);
        assert_eq!(all.threads[19].task, "Do 20\nin full");
        opened.toggle("t1", Some(19));
        assert!(!card(&opened).threads[19].open);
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
