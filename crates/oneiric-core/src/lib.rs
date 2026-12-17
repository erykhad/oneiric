//! Domain model for oneiric.
//!
//! This crate is the functional core: [`decide`] turns a command into events
//! and [`State::apply`] folds events into state. Nothing here performs IO,
//! spawns tasks or reads the clock; time and fresh IDs arrive through
//! [`DecideContext`].
//!
//! Two kinds of thing live here. A [`Project`] is a folder the user works
//! in, known by its root path; no two projects share a folder. A [`Thread`]
//! is one conversation with a coding agent, and may belong to a project.
//!
//! Modules follow the event-sourcing loop (ADR 0003): [`Command`]s go into
//! [`decide`], which yields [`Event`]s, which [`State::apply`] folds into the
//! projection. Ids, timestamps and project roots are value types of their own.

mod command;
mod decide;
mod event;
mod ids;
mod root;
mod state;

pub use command::Command;
pub use decide::{DecideContext, DecideError, decide};
pub use event::{Event, Subject};
pub use ids::{ProjectId, ThreadId, Timestamp};
pub use root::ProjectRoot;
pub use state::{Project, State, Thread};
