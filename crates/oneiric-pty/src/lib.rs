//! Terminals, without the network or a window: a shell on a
//! pseudo-terminal ([`Pty`]), its screen and scrollback ([`Screen`]), what
//! shell it is and how its commands are marked ([`shell`]), and the
//! variables it starts with ([`environment`]).
//!
//! The daemon owns every terminal, so its screen is kept here, by
//! `alacritty_terminal`, whether or not a client looks: it answers what
//! programs ask the terminal (where the cursor is, what it is), keeps the
//! scrollback, and can be handed to a client at any moment as text that
//! draws it again ([`Screen::snapshot`]), followed by what the program
//! writes from then on. A client needs only a terminal emulator.
//!
//! Commands are told apart by the marks a shell writes around its prompt
//! (`OSC 133`, FinalTerm's, and `OSC 633`, VS Code's), which the shells
//! oneiric knows are started with. A mark is not passed on: a prompt's
//! cells carry a hyperlink that names their command instead
//! ([`PROMPT_LINK`]), so it scrolls, wraps and is cleared with the text it
//! belongs to, here and in every client, with no line numbers to keep.
//!
//! The processes of a terminal end with it: closing a pseudo-console
//! (Windows) ends everything attached to it, and elsewhere the shell's
//! session is hung up. That is also what happens when the daemon dies.

mod env;
mod pty;
mod render;
mod scan;
mod screen;
pub mod shell;

pub use env::{EnvSources, environment, find_venv};
pub use pty::{Launch, Pty, PtyEvent, Runs};
pub use screen::{Block, BlockState, Fed, PROMPT_LINK, Restored, Screen, Size, is_on_the_network};
