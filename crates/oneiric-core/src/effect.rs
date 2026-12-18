//! What a decision asks the world to do: [`Effect`]s. They are data here;
//! the engine commits them with the decision's events (the outbox) and
//! runs them after the commit, and whatever they find out comes back as a
//! [`Command`], decided like any other.

use crate::Command;
#[cfg(feature = "test-support")]
use crate::ThreadId;

/// A side effect a decision asks for, committed with its events so it
/// exists if and only if they do, and run after the commit.
///
/// A release build has none yet: the first real ones (running a coding
/// agent, answering its approvals) arrive with the provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Test only and temporary: it exists so the outbox and the effect
    /// worker can be tested before any real effect does, and goes when
    /// the provider adds the first real one. Asked for by
    /// [`Command::Probe`]; it does nothing but what a test's executor does.
    #[cfg(feature = "test-support")]
    Probe { thread_id: ThreadId },
}

impl Effect {
    /// The command that records this effect ending without its result:
    /// the daemon stopped (or died) while it ran, or it could not run at
    /// all. The engine decides it for every effect a previous run left
    /// unfinished, so what happens next (giving up, or asking for the
    /// effect again) is a decision, not a blind retry.
    pub fn interrupted(&self) -> Command {
        match *self {
            #[cfg(feature = "test-support")]
            Self::Probe { thread_id } => Command::RenameThread {
                thread_id,
                title: "probe interrupted".into(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_interrupted_probe_renames_its_thread() {
        let probe = Effect::Probe {
            thread_id: ThreadId::new(2),
        };
        assert_eq!(
            probe.interrupted(),
            Command::RenameThread {
                thread_id: ThreadId::new(2),
                title: "probe interrupted".into(),
            }
        );
    }
}
