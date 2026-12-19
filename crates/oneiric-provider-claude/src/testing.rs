//! Test support for other crates, behind the `test-support` feature: a
//! fake `claude` ([`FakeClaude`]) that plays recordings from
//! `fixtures/claude-code/`, so the daemon's executor can run turns end to
//! end without the user's `claude` or login.

use std::sync::{Arc, Mutex, PoisonError};

use crate::replay;
use crate::run::{Launch, Launcher, Run, RunOptions};
use crate::session::Session;

/// One process of a recording: CLI version, scenario, and which process
/// in it (0 for the first `spawn`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recorded {
    pub version: String,
    pub scenario: String,
    pub process: usize,
    /// Where the recorder killed the process tree, the fake waits for the
    /// host to close it instead of exiting ([`Recorded::held_at_kill`]).
    pub held_at_kill: bool,
}

impl Recorded {
    pub fn new(version: &str, scenario: &str, process: usize) -> Self {
        Self {
            version: version.to_owned(),
            scenario: scenario.to_owned(),
            process,
            held_at_kill: false,
        }
    }

    /// Played so that where the recorder killed the process, the fake
    /// keeps running until the host closes it: a daemon that stops (or
    /// restarts) while this process runs kills it itself.
    pub fn held_at_kill(mut self) -> Self {
        self.held_at_kill = true;
        self
    }
}

/// A [`Launcher`] whose `claude`s play recordings, one per launch in the
/// order given (the last again for any launch after them), each played
/// leniently: it waits for lines of the recorded kinds, answers requests
/// the recording lacks (`set_permission_mode`) and gives the run's
/// request ids to the recorded answers. It keeps every launch's options.
#[derive(Debug, Clone)]
pub struct FakeClaude {
    plays: Arc<Vec<Recorded>>,
    launches: Arc<Mutex<Vec<RunOptions>>>,
}

impl FakeClaude {
    pub fn playing(plays: impl IntoIterator<Item = Recorded>) -> Self {
        Self {
            plays: Arc::new(plays.into_iter().collect()),
            launches: Arc::default(),
        }
    }

    /// The options of every launch so far, in order.
    pub fn launches(&self) -> Vec<RunOptions> {
        self.launches
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Launcher for FakeClaude {
    fn launch(&self, options: RunOptions) -> Launch {
        let index = {
            let mut launches = self.launches.lock().unwrap_or_else(PoisonError::into_inner);
            launches.push(options.clone());
            launches.len() - 1
        };
        let play = self.plays.get(index).or_else(|| self.plays.last()).cloned();
        Box::pin(async move {
            let play = play.ok_or_else(|| {
                crate::run::StartError::Spawn(crate::SpawnError::Start(
                    "the fake claude has no recording to play".into(),
                ))
            })?;
            let mut steps = replay::load(&play.version, &play.scenario, play.process);
            if play.held_at_kill {
                steps = replay::held_at_kill(steps);
            }
            let (transport, _player) = replay::play_leniently(steps);
            Run::begin_with(Session::over(transport), &options).await
        })
    }
}
