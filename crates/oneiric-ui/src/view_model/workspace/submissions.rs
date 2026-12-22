//! [`Submissions`]: the commands this window sent whose outcome has not
//! arrived yet, each under the [`SubmissionId`] its outcome comes back with.

use oneiric_protocol::ThreadId;
use oneiric_protocol::composer::WireAttachment;
use oneiric_protocol::start::WireIssueRef;

use super::{Group, Target};
use crate::view_model::SubmissionId;

/// What a submission was, for when its outcome arrives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Pending {
    /// A new thread, written in a draft in `draft`: its first message goes
    /// back in the composer, attachments too, and the issue picked back in
    /// its picker if it fails; if it goes through, the thread is opened in
    /// the draft's place, unless the draft was left.
    Thread {
        text: String,
        attachments: Vec<WireAttachment>,
        draft: Group,
        issue: Option<WireIssueRef>,
    },
    /// A message to a thread: it goes back in the thread's composer if it
    /// fails.
    Message {
        thread_id: ThreadId,
        text: String,
        attachments: Vec<WireAttachment>,
    },
    /// A new project.
    Project,
    /// An archive or unarchive: nothing to put back.
    Archive,
    /// A delete: nothing to put back.
    Delete,
    /// A stop of the selected thread's turn: nothing to put back.
    Stop,
    /// A stop of one task alone: its Stop button comes back if it fails.
    StopTask,
    /// A thread's choice of auto-resume: nothing to put back.
    AutoResume,
    /// A thread's choice of model, or of how hard it thinks: nothing to
    /// put back.
    Model,
    /// A thread's choice of permission mode: nothing to put back.
    Mode,
    /// A change to the selected thread's queue: nothing to put back.
    Queue,
    /// A git action from the git button: nothing to put back.
    Git,
    /// A rename: the name goes back into its row if it fails.
    Rename { target: Target, name: String },
    /// An answer to a thread's approval: nothing to put back; its card's
    /// buttons wait meanwhile.
    Approval {
        thread_id: ThreadId,
        request_id: String,
    },
    /// A retry of a thread's turn: nothing to put back; its Retry button
    /// waits meanwhile.
    Retry { thread_id: ThreadId, turn: u64 },
    /// A retry of a thread's worktree setup, or going on without it:
    /// nothing to put back; its buttons wait meanwhile.
    Setup { thread_id: ThreadId },
}

/// Submissions in flight, and the id the next one gets. Ids start at 1 and
/// are never reused, so a late outcome can never be taken for another's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Submissions {
    next: u64,
    in_flight: Vec<(SubmissionId, Pending)>,
}

impl Default for Submissions {
    fn default() -> Self {
        Self {
            next: 1,
            in_flight: Vec::new(),
        }
    }
}

impl Submissions {
    /// Record `pending` as sent; returns the id its outcome will carry.
    pub(super) fn start(&mut self, pending: Pending) -> SubmissionId {
        let id = SubmissionId(self.next);
        self.next += 1;
        self.in_flight.push((id, pending));
        id
    }

    /// The thread submission `id`, in flight, is a message to.
    pub(super) fn message_thread(&self, id: SubmissionId) -> Option<ThreadId> {
        self.in_flight
            .iter()
            .find_map(|(at, pending)| match pending {
                Pending::Message { thread_id, .. } if *at == id => Some(*thread_id),
                _ => None,
            })
    }

    /// Whether an answer to thread `thread_id`'s approval `request_id` is
    /// in flight.
    pub(super) fn answering(&self, thread_id: ThreadId, request_id: &str) -> bool {
        self.in_flight.iter().any(|(_, pending)| {
            matches!(pending, Pending::Approval { thread_id: t, request_id: r }
                if *t == thread_id && r == request_id)
        })
    }

    /// The requests of thread `thread_id` an answer to is in flight.
    pub(super) fn answered(&self, thread_id: ThreadId) -> Vec<String> {
        self.in_flight
            .iter()
            .filter_map(|(_, pending)| match pending {
                Pending::Approval {
                    thread_id: t,
                    request_id,
                } if *t == thread_id => Some(request_id.clone()),
                _ => None,
            })
            .collect()
    }

    /// The turns of thread `thread_id` whose retry is in flight.
    pub(super) fn retrying(&self, thread_id: ThreadId) -> Vec<u64> {
        self.in_flight
            .iter()
            .filter_map(|(_, pending)| match pending {
                Pending::Retry { thread_id: t, turn } if *t == thread_id => Some(*turn),
                _ => None,
            })
            .collect()
    }

    /// Whether a retry or skip of thread `thread_id`'s worktree setup is
    /// in flight.
    pub(super) fn setting_up(&self, thread_id: ThreadId) -> bool {
        self.in_flight.iter().any(
            |(_, pending)| matches!(pending, Pending::Setup { thread_id: t } if *t == thread_id),
        )
    }

    /// The submission `id`, no longer in flight, if it was: each outcome
    /// is used once.
    pub(super) fn finish(&mut self, id: SubmissionId) -> Option<Pending> {
        let index = self
            .in_flight
            .iter()
            .position(|(submitted, _)| *submitted == id)?;
        Some(self.in_flight.remove(index).1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_submission_gets_a_new_id_and_finishes_once() {
        let mut submissions = Submissions::default();
        let thread = Pending::Thread {
            text: "a".into(),
            attachments: Vec::new(),
            draft: Group::NoProject,
            issue: None,
        };
        let first = submissions.start(thread.clone());
        let second = submissions.start(Pending::Project);
        assert_eq!((first, second), (SubmissionId(1), SubmissionId(2)));
        assert_eq!(submissions.finish(second), Some(Pending::Project));
        assert_eq!(submissions.finish(second), None);
        assert_eq!(submissions.finish(first), Some(thread));
        assert_eq!(submissions.start(Pending::Project), SubmissionId(3));
    }
}
