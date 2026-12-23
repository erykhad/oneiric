//! `oneiric`'s integration tests, built as one program: every program in
//! `tests/` links the whole crate again, which costs build time and disk.
//! Add a test file here as a module; nextest still runs each test in a
//! process of its own.

mod click_through;
mod connection;
mod conversation;
mod keymap;
mod notifications;
mod settings_window;
mod terminal;
mod updates;
mod usage_meter;
