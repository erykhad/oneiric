//! `oneiric-server`'s integration tests, built as one program: every program in
//! `tests/` links the whole crate again, which costs build time and disk.
//! Add a test file here as a module; nextest still runs each test in a
//! process of its own.

mod auto_fetch;
mod auto_resume;
mod change_sources;
mod cli;
mod commit_messages;
mod composer;
mod created_threads;
mod git_actions;
mod git_commits;
mod git_status;
mod github;
mod open_items;
mod project_settings;
mod pull_requests;
mod self_update;
mod settings;
mod start_from;
mod terminals;
mod transcripts;
mod trial;
mod turns;
mod update_end_to_end;
mod updates;
mod worktrees;

/// The signed release server `oneiric-update`'s own tests use.
#[path = "../../../oneiric-update/tests/it/common/mod.rs"]
mod release_server;
