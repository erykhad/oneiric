//! `oneiric-ui`'s integration tests, built as one program: every program in
//! `tests/` links the whole crate again, which costs build time and disk.
//! Add a test file here as a module; nextest still runs each test in a
//! process of its own.

mod approval;
mod archive;
mod auto_resume;
mod composer;
mod conversation;
mod delete;
mod history;
mod keymap;
mod no_colour_literals;
mod open_items;
mod pull_requests;
mod rename;
mod sidebar;
mod subagents;
mod terminals;
mod title_bar;
mod unsent;
mod usage;
mod window_layout;
