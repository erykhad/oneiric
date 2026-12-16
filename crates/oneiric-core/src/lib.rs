//! Domain model for oneiric.
//!
//! This crate is the functional core: [`decide`] turns a command into events
//! and [`State::apply`] folds events into state. Nothing here performs IO,
//! spawns tasks or reads the clock; time and fresh IDs arrive through
//! [`DecideContext`].

mod ids;

pub use ids::{ThreadId, Timestamp};

use std::collections::BTreeMap;

/// A request to change state. Commands may be rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    CreateThread { title: String },
    RenameThread { thread_id: ThreadId, title: String },
}

/// A fact that happened. Events are never rejected once committed.
///
/// How events are stored is `oneiric-store`'s, and how clients see them is
/// the server's: neither follows these types' shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    ThreadCreated {
        thread_id: ThreadId,
        title: String,
        created_at: Timestamp,
    },
    ThreadRenamed {
        thread_id: ThreadId,
        title: String,
    },
}

impl Event {
    /// The thread the event is about.
    pub fn thread_id(&self) -> ThreadId {
        match self {
            Self::ThreadCreated { thread_id, .. } | Self::ThreadRenamed { thread_id, .. } => {
                *thread_id
            }
        }
    }
}

/// Inputs that would otherwise make [`decide`] impure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecideContext {
    pub now: Timestamp,
    pub next_thread_id: ThreadId,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DecideError {
    #[error("thread title must not be empty")]
    EmptyTitle,
    #[error("thread {0} does not exist")]
    UnknownThread(ThreadId),
}

/// Projection of all threads, rebuilt by folding events.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct State {
    pub threads: BTreeMap<ThreadId, Thread>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thread {
    pub id: ThreadId,
    pub title: String,
    pub created_at: Timestamp,
}

impl State {
    pub fn apply(&mut self, event: &Event) {
        match event {
            Event::ThreadCreated {
                thread_id,
                title,
                created_at,
            } => {
                self.threads.insert(
                    *thread_id,
                    Thread {
                        id: *thread_id,
                        title: title.clone(),
                        created_at: *created_at,
                    },
                );
            }
            Event::ThreadRenamed { thread_id, title } => {
                if let Some(thread) = self.threads.get_mut(thread_id) {
                    thread.title.clone_from(title);
                }
            }
        }
    }
}

/// Decide which events a command produces against the current state.
pub fn decide(
    state: &State,
    command: &Command,
    ctx: DecideContext,
) -> Result<Vec<Event>, DecideError> {
    match command {
        Command::CreateThread { title } => {
            let title = validated_title(title)?;
            Ok(vec![Event::ThreadCreated {
                thread_id: ctx.next_thread_id,
                title,
                created_at: ctx.now,
            }])
        }
        Command::RenameThread { thread_id, title } => {
            if !state.threads.contains_key(thread_id) {
                return Err(DecideError::UnknownThread(*thread_id));
            }
            let title = validated_title(title)?;
            Ok(vec![Event::ThreadRenamed {
                thread_id: *thread_id,
                title,
            }])
        }
    }
}

fn validated_title(title: &str) -> Result<String, DecideError> {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return Err(DecideError::EmptyTitle);
    }
    Ok(trimmed.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(id: u64) -> DecideContext {
        DecideContext {
            now: Timestamp::from_millis(1_000),
            next_thread_id: ThreadId::new(id),
        }
    }

    #[test]
    fn create_thread_emits_created_event_with_trimmed_title() {
        let events = decide(
            &State::default(),
            &Command::CreateThread {
                title: "  Fix login  ".into(),
            },
            ctx(7),
        )
        .unwrap();

        assert_eq!(
            events,
            vec![Event::ThreadCreated {
                thread_id: ThreadId::new(7),
                title: "Fix login".into(),
                created_at: Timestamp::from_millis(1_000),
            }]
        );
    }

    #[test]
    fn empty_title_is_rejected() {
        let result = decide(
            &State::default(),
            &Command::CreateThread {
                title: "   ".into(),
            },
            ctx(1),
        );
        assert_eq!(result, Err(DecideError::EmptyTitle));
    }

    #[test]
    fn renaming_unknown_thread_is_rejected() {
        let result = decide(
            &State::default(),
            &Command::RenameThread {
                thread_id: ThreadId::new(9),
                title: "x".into(),
            },
            ctx(1),
        );
        assert_eq!(result, Err(DecideError::UnknownThread(ThreadId::new(9))));
    }

    #[test]
    fn applying_events_builds_the_projection() {
        let mut state = State::default();
        for command in [
            Command::CreateThread {
                title: "First".into(),
            },
            Command::RenameThread {
                thread_id: ThreadId::new(1),
                title: "Renamed".into(),
            },
        ] {
            for event in decide(&state, &command, ctx(1)).unwrap() {
                state.apply(&event);
            }
        }
        assert_eq!(state.threads[&ThreadId::new(1)].title, "Renamed");
    }
}
