//! Test support for other crates, behind the `test-support` feature: a
//! fake `claude` ([`FakeClaude`]) that plays recordings from
//! `fixtures/claude-code/`, so the daemon's executor can run turns end to
//! end without the user's `claude` or login, and prints what a draft's
//! `claude` prints ([`draft_output`], [`NOT_LOGGED_IN_OUTPUT`]).

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use crate::commands::{CommandLister, Listing, SlashCommand};
use crate::draft::{self, ChangesToDescribe, CommitDrafter, DraftError, Drafting};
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
///
/// As a [`CommitDrafter`] it prints what [`FakeClaude::drafting`] gave it
/// (a draft's `claude` prints one JSON result), read as the user's own
/// `claude`'s output is, and keeps every draft's folder and prompt.
#[derive(Debug, Clone)]
pub struct FakeClaude {
    plays: Arc<Vec<Recorded>>,
    launches: Arc<Mutex<Vec<RunOptions>>>,
    draft_output: Arc<Mutex<Option<String>>>,
    drafts: Arc<Mutex<Vec<Drafted>>>,
    commands: Arc<Vec<SlashCommand>>,
    written: replay::Written,
}

/// A draft a [`FakeClaude`] was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drafted {
    /// The working folder it ran in.
    pub cwd: PathBuf,
    /// What it read on stdin.
    pub prompt: String,
}

/// What `claude -p --output-format json` prints when it answers `reply`.
pub fn draft_output(reply: &str) -> String {
    serde_json::json!({
        "type": "result",
        "subtype": "success",
        "is_error": false,
        "num_turns": 1,
        "result": reply,
    })
    .to_string()
}

/// What `claude -p --output-format json` 2.1.352 prints with no login.
pub const NOT_LOGGED_IN_OUTPUT: &str = r#"{"type":"result","subtype":"success","is_error":true,"num_turns":1,"api_error_status":null,"api_error":"no_credential","result":"Not logged in · Please run /login"}"#;

impl FakeClaude {
    pub fn playing(plays: impl IntoIterator<Item = Recorded>) -> Self {
        Self {
            plays: Arc::new(plays.into_iter().collect()),
            launches: Arc::default(),
            draft_output: Arc::default(),
            drafts: Arc::default(),
            commands: Arc::default(),
            written: replay::Written::default(),
        }
    }

    /// Every line the daemon wrote to its `claude`s so far, as JSON: user
    /// messages, control requests and answers.
    pub fn written(&self) -> Vec<serde_json::Value> {
        self.written.lines()
    }

    /// The commands and skills it offers in every folder.
    pub fn offering(mut self, commands: impl IntoIterator<Item = SlashCommand>) -> Self {
        self.commands = Arc::new(commands.into_iter().collect());
        self
    }

    /// What a draft's `claude` prints from now on (see [`draft_output`]).
    /// Until it is given, a draft fails as a `claude` that cannot start.
    pub fn drafting(self, stdout: impl Into<String>) -> Self {
        self.print_for_drafts(stdout);
        self
    }

    /// The same, for a fake already handed out (clones share it).
    pub fn print_for_drafts(&self, stdout: impl Into<String>) {
        *self
            .draft_output
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(stdout.into());
    }

    /// Every draft so far, in order.
    pub fn drafts(&self) -> Vec<Drafted> {
        self.drafts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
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
        let written = self.written.clone();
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
            let (transport, _player) = replay::play_into(steps, written);
            Run::begin_with(Session::over(transport), &options).await
        })
    }
}

impl CommandLister for FakeClaude {
    fn list(&self, _cwd: PathBuf) -> Listing {
        let commands = self.commands.as_ref().clone();
        Box::pin(async move { Ok(commands) })
    }
}

impl CommitDrafter for FakeClaude {
    fn draft(&self, cwd: PathBuf, changes: ChangesToDescribe) -> Drafting {
        let prompt = draft::prompt(&changes);
        self.drafts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Drafted { cwd, prompt });
        let output = self
            .draft_output
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        Box::pin(async move {
            let output = output
                .ok_or_else(|| DraftError::Start("the fake claude has no draft to print".into()))?;
            draft::read_output(&output, "", true)
        })
    }
}
