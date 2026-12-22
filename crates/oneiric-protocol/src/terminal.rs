//! Terminals, as clients show them (ADR 0026).
//!
//! The daemon owns every terminal: its shell, its screen and its
//! scrollback. A client that sends [`crate::ClientMessage::WatchTerminals`]
//! for a thread gets the list of its terminals
//! ([`crate::ServerMessage::Terminals`]) and what each shows
//! ([`crate::ServerMessage::TerminalScreen`]), as text that draws it on an
//! empty terminal emulator of the size it names; then what each writes
//! ([`crate::ServerMessage::TerminalOutput`]), to draw on. The daemon
//! answers what programs ask a terminal about itself, so a client's
//! emulator must not; colours and the clipboard are the client's to answer
//! for.
//!
//! The cells of each prompt carry a hyperlink, [`PROMPT_LINK`] followed by
//! the number of the command typed at it ([`WireBlock::id`]): that is where
//! a command and its output start.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The start of the hyperlink a prompt's cells carry; the command's number
/// follows.
pub const PROMPT_LINK: &str = "oneiric-prompt:";

/// A terminal's id on the wire: a bare number, allocated by the daemon and
/// never used again.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct TerminalId(u64);

impl TerminalId {
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    pub const fn get(self) -> u64 {
        self.0
    }
}

/// A terminal of a thread, but for what it shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireTerminal {
    pub terminal_id: TerminalId,
    /// Terminals with the same number share a tab, side by side in the
    /// order they are listed.
    pub tab: u64,
    pub kind: WireTerminalKind,
    /// The shell it runs, for people (`PowerShell`, `bash`).
    pub shell: String,
    /// The title the program in it gave it, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The folder the shell is in, as far as is known: an absolute path on
    /// the daemon's machine.
    pub folder: String,
    pub state: WireTerminalState,
    /// The port what runs in it serves on, by the local address it
    /// printed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
}

/// What a terminal is for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireTerminalKind {
    /// A shell to type into.
    Shell,
    /// One command, a project's script or one run again: it ends when the
    /// command does, and stays to be read.
    Command {
        /// The script's name, or the command itself.
        name: String,
        command: String,
    },
    /// The program that is its thread's agent (a terminal thread's own).
    Agent { command: String },
}

/// Whether anything runs in a terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum WireTerminalState {
    /// The shell waits at its prompt, or does not say what it does.
    Idle,
    /// A command runs.
    Running,
    /// The terminal's program ended, with `exit_code` if it is known.
    Exited {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
    },
}

/// A command run at a terminal's prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireBlock {
    /// Its number in the terminal, never used again in it: its prompt's
    /// cells name it ([`PROMPT_LINK`]).
    pub id: u64,
    /// As typed, if the shell said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    pub state: WireBlockState,
}

/// How far a command has got.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum WireBlockState {
    /// The prompt waits for it.
    Prompt,
    Running,
    /// It ended, with `exit_code` if the shell said.
    Finished {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
    },
}

/// How many terminals a thread has open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireTerminalCount {
    pub thread_id: crate::ThreadId,
    pub count: u32,
}

/// A file or folder a terminal's text names, found on the daemon's
/// machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireLocatedFile {
    /// An absolute path.
    pub path: String,
    /// Where it is in the thread's folder, with `/`; left out for one
    /// outside of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_folder: Option<String>,
    /// Opening it with the system only shows it. Any other may be a program
    /// or a script, which text a program printed must not start: show it in
    /// its folder instead.
    pub shows: bool,
}

/// What to open a terminal for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "open", rename_all = "snake_case")]
pub enum WireOpenTerminal {
    /// The user's shell, with `typed` at its prompt, not yet run, if given.
    Shell {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        typed: Option<String>,
    },
    /// The script `name` of the project (`oneiric.json`), in the terminal
    /// it last ran in, if that is still open.
    Script { name: String },
    /// A command the agent ran, again: in the shell the agent runs its
    /// commands in.
    AgentCommand { command: String },
}

/// A script of a project, from its `oneiric.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireScript {
    pub name: String,
    pub command: String,
}
