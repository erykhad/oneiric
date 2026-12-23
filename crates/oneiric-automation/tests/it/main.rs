//! `oneiric-automation`'s integration tests, built as one program: every program in
//! `tests/` links the whole crate again, which costs build time and disk.
//! Add a test file here as a module; nextest still runs each test in a
//! process of its own.

mod against_daemon;
mod claude_fixtures;
mod driver;
mod registry;
