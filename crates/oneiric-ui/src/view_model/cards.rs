//! The cards Claude's questions and plans show in the conversation, as
//! the canvas's boards 25–31 draw them: a question to answer (one at a
//! time, its options numbered or ticked, the composer for an answer of
//! one's own), the answers once given, and a plan to approve or send back.
//!
//! The daemon sends what was asked and how it was answered
//! ([`WireRequestKind`], [`WireApprovalOutcome`]); where the user is in
//! answering a request's questions is this window's own state
//! ([`AskProgress`]), kept until the answers are sent.

use oneiric_protocol::transcript::WireApprovalOutcome;
use oneiric_protocol::{
    WireAnswer, WireApproval, WireApprovalDecision, WirePermissionMode, WireQuestion,
    WireRequestKind,
};

/// What the composer says while a question waits for an answer.
pub const ASK_PLACEHOLDER: &str = "Or type your own answer…";
/// What the composer says while a plan waits to be approved.
pub const PLAN_PLACEHOLDER: &str = "Or tell Claude what to change — it keeps planning…";

/// The question card's buttons, and the plan card's.
pub const SKIP_LABEL: &str = "Skip";
pub const BACK_LABEL: &str = "Back";
pub const CONTINUE_LABEL: &str = "Continue";
pub const SEND_ANSWERS_LABEL: &str = "Send answers";
pub const KEEP_PLANNING_LABEL: &str = "Keep planning";
pub const APPROVE_ASKING_LABEL: &str = "Approve, ask before edits";
pub const APPROVE_EDITS_LABEL: &str = "Approve, auto-accept edits";
/// What an answered plan's card says.
pub const PLAN_APPROVED_LABEL: &str = "Plan approved";
pub const PLAN_SENT_BACK_LABEL: &str = "Plan sent back";
pub const PLAN_NOT_REVIEWED_LABEL: &str = "Plan not reviewed";

/// Where the user is in answering one request's questions: the question
/// shown, and the answers given to those before it (and to later ones,
/// if they went back).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AskProgress {
    pub index: usize,
    pub answers: Vec<WireAnswer>,
}

impl AskProgress {
    /// The answer being given to the question shown.
    fn current_mut(&mut self) -> &mut WireAnswer {
        if self.answers.len() <= self.index {
            self.answers.resize(self.index + 1, WireAnswer::default());
        }
        &mut self.answers[self.index]
    }

    /// Choose option `label` of `question`, the one shown: for one
    /// choice it replaces the last; for several it is ticked or unticked.
    pub fn choose(&mut self, question: &WireQuestion, label: &str) {
        let multi = question.multi_select;
        let answer = self.current_mut();
        if multi {
            if let Some(at) = answer.chosen.iter().position(|chosen| chosen == label) {
                answer.chosen.remove(at);
            } else {
                // Kept in the options' order.
                answer.chosen.push(label.to_owned());
                answer.chosen.sort_by_key(|chosen| {
                    question
                        .options
                        .iter()
                        .position(|option| option.label == *chosen)
                });
            }
        } else {
            answer.chosen = vec![label.to_owned()];
        }
    }

    /// Go on from the question shown, with `typed` as its answer in the
    /// user's words (nothing typed keeps none): added to the options
    /// ticked (`multi`), or in place of the one chosen ("type another
    /// answer"). Returns every answer once the last question has one, for
    /// sending.
    pub fn next(&mut self, count: usize, multi: bool, typed: &str) -> Option<Vec<WireAnswer>> {
        let typed = typed.trim();
        let answer = self.current_mut();
        answer.other = (!typed.is_empty()).then(|| typed.to_owned());
        if !multi && answer.other.is_some() {
            answer.chosen.clear();
        }
        self.advance(count)
    }

    /// Skip the question shown: it gets no answer.
    pub fn skip(&mut self, count: usize) -> Option<Vec<WireAnswer>> {
        *self.current_mut() = WireAnswer::default();
        self.advance(count)
    }

    /// Back to the question before; returns what was typed for it, to put
    /// back in the composer.
    pub fn back(&mut self) -> Option<String> {
        self.index = self.index.checked_sub(1)?;
        self.current_mut().other.clone()
    }

    fn advance(&mut self, count: usize) -> Option<Vec<WireAnswer>> {
        if self.index + 1 < count {
            self.index += 1;
            return None;
        }
        let mut answers = self.answers.clone();
        answers.resize(count, WireAnswer::default());
        Some(answers)
    }
}

/// A question waiting for an answer, as its card shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskCard {
    pub request_id: String,
    /// The question's short label, as a chip.
    pub header: String,
    /// "Question 2 of 2 · Storage: Redis": where it is among several, and
    /// what the ones before were answered. `None` for a lone question.
    pub progress: Option<String>,
    pub question: String,
    /// Several options may be ticked, not one chosen.
    pub multi: bool,
    pub options: Vec<AskOption>,
    /// The line beside the buttons: how to answer.
    pub hint: String,
    /// There is a question before this one.
    pub back: bool,
    /// The last question sends the answers; others go on to the next.
    pub last: bool,
    /// Its answers are on their way: the buttons wait.
    pub waiting: bool,
}

/// One option on a question's card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskOption {
    /// From 1, the key that chooses it.
    pub number: usize,
    pub label: String,
    pub description: String,
    pub chosen: bool,
}

impl AskCard {
    /// The card for question `progress.index` of `questions`.
    pub fn new(
        request_id: &str,
        questions: &[WireQuestion],
        progress: &AskProgress,
        waiting: bool,
    ) -> Option<Self> {
        let index = progress.index.min(questions.len().checked_sub(1)?);
        let question = &questions[index];
        let current = progress.answers.get(index);
        let before: Vec<String> = questions[..index]
            .iter()
            .zip(&progress.answers)
            .map(|(question, answer)| format!("{}: {}", question.header, answer_text(answer)))
            .collect();
        let progress = (questions.len() > 1).then(|| {
            let mut words = format!("Question {} of {}", index + 1, questions.len());
            for answered in &before {
                words.push_str(" · ");
                words.push_str(answered);
            }
            words
        });
        let count = question.options.len();
        Some(Self {
            request_id: request_id.to_owned(),
            header: question.header.clone(),
            progress,
            question: question.question.clone(),
            multi: question.multi_select,
            options: question
                .options
                .iter()
                .enumerate()
                .map(|(at, option)| AskOption {
                    number: at + 1,
                    label: option.label.clone(),
                    description: option.description.clone(),
                    chosen: current.is_some_and(|answer| answer.chosen.contains(&option.label)),
                })
                .collect(),
            hint: if question.multi_select {
                "Pick any. What you type below is added to them.".to_owned()
            } else if count > 1 {
                format!("Press 1–{count}, or type another answer below.")
            } else {
                "Press 1, or type another answer below.".to_owned()
            },
            back: index > 0,
            last: index + 1 == questions.len(),
            waiting,
        })
    }
}

/// How an answered question card reads: a check, "Answered · 2
/// questions", then each question's label and its answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnsweredCard {
    /// The questions got answers (a check), or none (a dash).
    pub answered: bool,
    pub title: String,
    pub meta: Option<String>,
    /// Each answered question's label and answer.
    pub lines: Vec<(String, String)>,
}

impl AnsweredCard {
    /// The card for `questions`, which ended with `outcome`.
    pub fn new(questions: &[WireQuestion], outcome: &WireApprovalOutcome) -> Self {
        let not_answered = |title: &str, meta: &str| Self {
            answered: false,
            title: title.to_owned(),
            meta: Some(meta.to_owned()),
            lines: Vec::new(),
        };
        match outcome {
            WireApprovalOutcome::Answered { answers }
                if answers.iter().any(|answer| !is_skipped(answer)) =>
            {
                let count = questions.len();
                Self {
                    answered: true,
                    title: "Answered".to_owned(),
                    meta: Some(if count == 1 {
                        "1 question".to_owned()
                    } else {
                        format!("{count} questions")
                    }),
                    lines: questions
                        .iter()
                        .zip(answers)
                        .map(|(question, answer)| (question.header.clone(), answer_text(answer)))
                        .collect(),
                }
            }
            WireApprovalOutcome::Answered { .. } => {
                not_answered("Skipped", "Claude was told you didn’t answer")
            }
            WireApprovalOutcome::Denied => {
                not_answered("Declined", "Claude was told you didn’t answer")
            }
            _ => not_answered("Not answered", "The turn ended first"),
        }
    }
}

/// A plan, as its card shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanCard {
    pub request_id: String,
    /// The plan, in Markdown.
    pub plan: String,
    pub state: PlanState,
    /// The plan shows: always while it waits; once answered, when opened
    /// ("Show plan").
    pub open: bool,
    /// Its answer is on its way: the buttons wait.
    pub waiting: bool,
}

/// How a plan stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanState {
    /// It waits to be approved or sent back.
    Pending,
    /// Approved: "auto-accept edits" or "ask before edits".
    Approved { mode: &'static str },
    /// Sent back, with what the user said to change.
    SentBack { feedback: Option<String> },
    /// Nobody answered it: the turn ended first.
    NotReviewed,
}

impl PlanState {
    pub fn of(outcome: Option<&WireApprovalOutcome>) -> Self {
        match outcome {
            None => Self::Pending,
            Some(WireApprovalOutcome::PlanApproved { mode }) => Self::Approved {
                mode: match mode {
                    WirePermissionMode::AcceptEdits
                    | WirePermissionMode::Auto
                    | WirePermissionMode::BypassPermissions => "auto-accept edits",
                    WirePermissionMode::Default
                    | WirePermissionMode::Plan
                    | WirePermissionMode::DontAsk => "ask before edits",
                },
            },
            Some(WireApprovalOutcome::PlanSentBack { feedback }) => Self::SentBack {
                feedback: feedback.clone(),
            },
            Some(WireApprovalOutcome::Denied) => Self::SentBack { feedback: None },
            Some(_) => Self::NotReviewed,
        }
    }
}

/// What Enter in the composer answers a plan with: with words typed, the
/// plan goes back with them (Claude plans on); with none, it is approved
/// with edits auto-accepted, the card's Enter button (board 29).
pub fn plan_answer(typed: &str) -> WireApprovalDecision {
    let typed = typed.trim();
    if typed.is_empty() {
        WireApprovalDecision::ApprovePlan {
            mode: WirePermissionMode::AcceptEdits,
        }
    } else {
        WireApprovalDecision::KeepPlanning {
            feedback: Some(typed.to_owned()),
        }
    }
}

/// A question or a plan the selected thread's agent waits for, which
/// the composer answers while it waits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingAsk {
    Question(String),
    Plan(String),
}

impl PendingAsk {
    /// The first question or plan among a thread's `approvals`.
    pub fn of(approvals: &[WireApproval]) -> Option<Self> {
        approvals.iter().find_map(|approval| match approval.kind {
            WireRequestKind::Question { .. } => Some(Self::Question(approval.request_id.clone())),
            WireRequestKind::Plan { .. } => Some(Self::Plan(approval.request_id.clone())),
            WireRequestKind::Tool | WireRequestKind::Threads { .. } => None,
        })
    }

    /// What the agent's header says while it waits: "Needs answer", or
    /// "Plan ready" (boards 25 and 29).
    pub fn waiting_label(&self) -> &'static str {
        match self {
            Self::Question(_) => "Needs answer",
            Self::Plan(_) => "Plan ready",
        }
    }

    pub fn placeholder(&self) -> &'static str {
        match self {
            Self::Question(_) => ASK_PLACEHOLDER,
            Self::Plan(_) => PLAN_PLACEHOLDER,
        }
    }
}

/// What a question was answered, in words: the options chosen and what
/// was typed, or "Skipped".
pub fn answer_text(answer: &WireAnswer) -> String {
    let words: Vec<&str> = answer
        .chosen
        .iter()
        .map(String::as_str)
        .chain(answer.other.as_deref())
        .collect();
    if words.is_empty() {
        "Skipped".to_owned()
    } else {
        words.join(", ")
    }
}

fn is_skipped(answer: &WireAnswer) -> bool {
    answer.chosen.is_empty() && answer.other.is_none()
}

#[cfg(test)]
mod tests {
    use oneiric_protocol::WireQuestionOption;

    use super::*;

    fn question(header: &str, multi: bool, labels: &[&str]) -> WireQuestion {
        WireQuestion {
            header: header.into(),
            question: format!("{header}?"),
            options: labels
                .iter()
                .map(|label| WireQuestionOption {
                    label: (*label).into(),
                    description: String::new(),
                })
                .collect(),
            multi_select: multi,
        }
    }

    fn questions() -> Vec<WireQuestion> {
        vec![
            question("Storage", false, &["Redis", "In memory", "Postgres"]),
            question(
                "Routes",
                true,
                &["/api/export", "/api/reports", "/api/search"],
            ),
        ]
    }

    /// Questions go one at a time: one choice replaces the last, ticks
    /// toggle in the options' order, what is typed goes with the answer,
    /// and the last question sends them all.
    #[test]
    fn questions_are_answered_one_at_a_time_and_sent_together() {
        let questions = questions();
        let mut progress = AskProgress::default();
        let card = AskCard::new("q", &questions, &progress, false).unwrap();
        assert_eq!(card.progress.as_deref(), Some("Question 1 of 2"));
        assert_eq!(card.hint, "Press 1–3, or type another answer below.");
        assert!(!card.back && !card.last);
        progress.choose(&questions[0], "In memory");
        progress.choose(&questions[0], "Redis");
        assert_eq!(progress.next(2, false, "  "), None);
        let card = AskCard::new("q", &questions, &progress, false).unwrap();
        assert_eq!(
            card.progress.as_deref(),
            Some("Question 2 of 2 · Storage: Redis")
        );
        assert!(card.multi && card.back && card.last);
        assert_eq!(card.hint, "Pick any. What you type below is added to them.");
        progress.choose(&questions[1], "/api/reports");
        progress.choose(&questions[1], "/api/search");
        progress.choose(&questions[1], "/api/export");
        progress.choose(&questions[1], "/api/search");
        let card = AskCard::new("q", &questions, &progress, true).unwrap();
        let chosen: Vec<_> = card
            .options
            .iter()
            .map(|option| (option.number, option.chosen))
            .collect();
        assert_eq!(chosen, [(1, true), (2, true), (3, false)]);
        assert!(card.waiting);
        assert_eq!(
            progress.next(2, true, "and /api/files"),
            Some(vec![
                WireAnswer {
                    chosen: vec!["Redis".into()],
                    other: None,
                },
                WireAnswer {
                    chosen: vec!["/api/export".into(), "/api/reports".into()],
                    other: Some("and /api/files".into()),
                },
            ])
        );
    }

    /// Back returns to the question before with what was typed for it;
    /// Skip leaves a question without an answer.
    #[test]
    fn back_and_skip() {
        let questions = questions();
        let mut progress = AskProgress::default();
        assert_eq!(progress.back(), None);
        assert_eq!(progress.next(2, false, "SQLite"), None);
        assert_eq!(progress.back(), Some("SQLite".into()));
        // Words typed for one choice are another answer, in its place.
        progress.choose(&questions[0], "Redis");
        assert_eq!(progress.next(2, false, "SQLite"), None);
        assert_eq!(progress.answers[0].chosen, Vec::<String>::new());
        assert_eq!(progress.back(), Some("SQLite".into()));
        assert_eq!(progress.index, 0);
        assert_eq!(progress.skip(2), None);
        let card = AskCard::new("q", &questions, &progress, false).unwrap();
        assert_eq!(
            card.progress.as_deref(),
            Some("Question 2 of 2 · Storage: Skipped")
        );
        assert_eq!(
            progress.skip(2),
            Some(vec![WireAnswer::default(), WireAnswer::default()])
        );
        // A lone question has no progress line.
        let lone = vec![question("Language", false, &["Rust", "Go"])];
        let card = AskCard::new("q", &lone, &AskProgress::default(), false).unwrap();
        assert_eq!(card.progress, None);
        assert!(card.last);
    }

    #[test]
    fn answered_questions_read_as_their_answers() {
        let questions = questions();
        let answered = AnsweredCard::new(
            &questions,
            &WireApprovalOutcome::Answered {
                answers: vec![
                    WireAnswer {
                        chosen: vec!["Redis".into()],
                        other: None,
                    },
                    WireAnswer {
                        chosen: vec!["/api/export".into()],
                        other: Some("also /api/files".into()),
                    },
                ],
            },
        );
        assert_eq!(
            answered,
            AnsweredCard {
                answered: true,
                title: "Answered".into(),
                meta: Some("2 questions".into()),
                lines: vec![
                    ("Storage".into(), "Redis".into()),
                    ("Routes".into(), "/api/export, also /api/files".into()),
                ],
            }
        );
        let skipped = AnsweredCard::new(
            &questions,
            &WireApprovalOutcome::Answered {
                answers: vec![WireAnswer::default(), WireAnswer::default()],
            },
        );
        assert_eq!(
            (skipped.answered, skipped.title.as_str()),
            (false, "Skipped")
        );
        let ended = AnsweredCard::new(&questions, &WireApprovalOutcome::Cancelled);
        assert_eq!(ended.title, "Not answered");
    }

    #[test]
    fn a_plans_state_says_how_it_was_answered() {
        assert_eq!(PlanState::of(None), PlanState::Pending);
        assert_eq!(
            PlanState::of(Some(&WireApprovalOutcome::PlanApproved {
                mode: WirePermissionMode::AcceptEdits
            })),
            PlanState::Approved {
                mode: "auto-accept edits"
            }
        );
        assert_eq!(
            PlanState::of(Some(&WireApprovalOutcome::PlanSentBack {
                feedback: Some("No Redis.".into())
            })),
            PlanState::SentBack {
                feedback: Some("No Redis.".into())
            }
        );
        assert_eq!(
            PlanState::of(Some(&WireApprovalOutcome::Cancelled)),
            PlanState::NotReviewed
        );
    }
}
