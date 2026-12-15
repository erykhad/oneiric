//! The desktop app as a library, so tests drive the same wiring `main` uses.
//!
//! - [`connection`]: the connection thread (protocol client, reconnect and
//!   resume, outgoing commands).
//! - [`app`]: the thread list view wired to a connection.

pub mod app;
pub mod connection;
