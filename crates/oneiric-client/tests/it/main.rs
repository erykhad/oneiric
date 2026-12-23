//! `oneiric-client`'s integration tests, built as one program: every program in
//! `tests/` links the whole crate again, which costs build time and disk.
//! Add a test file here as a module; nextest still runs each test in a
//! process of its own.

mod local_only;
mod protocol_boundary;
mod providers;
mod usage;
