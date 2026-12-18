//! Dev-only tooling for the oneiric desktop app. Nothing here ships: the
//! release `oneiric` binary does not depend on this crate, and `cargo deny`
//! keeps it that way.
//!
//! - [`driver`]: clicks and keystrokes into a live window by selector, through
//!   GPUI's real input dispatch.
//! - [`mcp`]: the MCP control surface that exposes the driver and screenshots
//!   to coding agents, on 127.0.0.1 only.
//! - [`registry`]: where each tagged element was laid out, which the driver
//!   reads; the driver installs it as `oneiric-ui`'s layout observer.
//! - [`brand`]: the Windows app icon, rendered from the logo's SVG.
//! - [`claude_record`]: records the real Claude Code CLI's stream-json and
//!   control protocol as golden transcripts (`record-claude`, binary).
//! - `oneiric-dev` (binary): the desktop app with the control surface
//!   started. `just dev` runs it. `brand-icon` (binary) writes the icon.
//!
//! In builds without debug assertions the crate is empty and `oneiric-dev`
//! refuses to run, so a release build of the whole workspace still works but
//! cannot contain the control surface.

#[cfg(debug_assertions)]
pub mod brand;
#[cfg(debug_assertions)]
pub mod claude_record;
#[cfg(debug_assertions)]
pub mod driver;
#[cfg(debug_assertions)]
pub mod mcp;
#[cfg(debug_assertions)]
pub mod registry;
