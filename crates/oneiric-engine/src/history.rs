//! [`History`]: where in the log each project and thread last changed. It
//! orders threads (most recently changed first) and tells the engine what a
//! resuming client missed, without reading the store again.

use std::collections::HashMap;

use oneiric_core::{ProjectId, Subject};

/// Where in the log each project and thread changed: the thread order (most
/// recent first) and what a resuming client missed.
#[derive(Debug, Default)]
pub(crate) struct History {
    /// The event that last changed each project and thread.
    last: HashMap<Subject, u64>,
    /// The event that created each project.
    created: HashMap<ProjectId, u64>,
}

impl History {
    /// The event at `seq` changed `subject`.
    pub(crate) fn record(&mut self, subject: Subject, seq: u64) {
        self.last.insert(subject, seq);
        if let Subject::Project(id) = subject {
            self.created.entry(id).or_insert(seq);
        }
    }

    /// The event that last changed `subject`, if any did.
    pub(crate) fn last(&self, subject: Subject) -> Option<u64> {
        self.last.get(&subject).copied()
    }

    /// Each project and thread changed after `after`, with the event that
    /// last changed it, in no particular order.
    pub(crate) fn changed_after(&self, after: u64) -> impl Iterator<Item = (u64, Subject)> + '_ {
        self.last
            .iter()
            .filter(move |(_, seq)| **seq > after)
            .map(|(subject, seq)| (*seq, *subject))
    }

    /// Whether rows sent in the order of their last change would mislead a
    /// client that last saw `after`. They would if a project the client has
    /// never seen changed again after it was created: it would then arrive
    /// after threads in it, or after projects created later, which a client
    /// adds after it. Otherwise each new project arrives in creation order
    /// and before its threads, and known projects keep their place.
    pub(crate) fn reorders_after(&self, after: u64) -> bool {
        self.created.iter().any(|(id, created)| {
            *created > after && self.last(Subject::Project(*id)) > Some(*created)
        })
    }
}

#[cfg(test)]
mod tests {
    use oneiric_core::ThreadId;

    use super::*;

    fn project(id: u64) -> Subject {
        Subject::Project(ProjectId::new(id))
    }

    fn thread(id: u64) -> Subject {
        Subject::Thread(ThreadId::new(id))
    }

    #[test]
    fn only_the_last_change_of_each_subject_counts() {
        let mut history = History::default();
        history.record(thread(1), 1);
        history.record(thread(2), 2);
        history.record(thread(1), 3);
        assert_eq!(history.last(thread(1)), Some(3));
        let mut changed: Vec<_> = history.changed_after(1).collect();
        changed.sort_unstable();
        assert_eq!(changed, vec![(2, thread(2)), (3, thread(1))]);
        assert_eq!(history.changed_after(3).count(), 0);
    }

    #[test]
    fn a_new_project_changed_again_since_reorders() {
        let mut history = History::default();
        history.record(project(1), 1);
        history.record(thread(1), 2);
        assert!(!history.reorders_after(0));
        history.record(project(1), 3);
        // A client that never saw the project would get it after its thread.
        assert!(history.reorders_after(0));
        // A client that saw it created keeps it in place.
        assert!(!history.reorders_after(1));
    }
}
