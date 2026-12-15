//! The desktop app as a library, so tests drive the same wiring `main` uses.
//!
//! - [`connection`]: the connection thread (protocol client, reconnect and
//!   resume, outgoing commands).
//! - [`app`]: the thread list view wired to a connection.
//! - [`driver`]: clicking and typing into a live window by selector.
//! - `automation` (feature `automation`, dev builds only): the MCP server
//!   that exposes the driver and screenshots to coding agents.

// The automation surface must never reach a release build.
#[cfg(all(feature = "automation", not(debug_assertions)))]
compile_error!(
    "the `automation` feature is a dev-only control surface; it is refused in builds \
     without debug assertions (release builds)"
);

pub mod app;
#[cfg(feature = "automation")]
pub mod automation;
pub mod connection;
pub mod driver;
