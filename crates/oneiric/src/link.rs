//! Links to a thread, which start the app or reach the one that runs:
//! `oneiric://127.0.0.1:7878/thread/42`. A Windows notification opens one
//! when it is clicked (ADR 0032).
//!
//! Anything on the machine can open such a link, a web page included. So
//! all it can do is show a thread, and not one in the archive. The daemon it
//! names is only ever compared: the app never connects to one because a link
//! says so.

use std::fmt;

use oneiric_protocol::ThreadId;

use crate::{DEFAULT_DAEMON, Start, notify};

/// The option that opens a link. It comes with the link and nothing else, so
/// a link that breaks out of its quotes cannot bring options of its own.
pub const OPEN_FLAG: &str = "--open";

/// A thread of one daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ThreadLink {
    /// The daemon's host and port.
    pub(crate) daemon: String,
    pub(crate) thread_id: ThreadId,
}

impl ThreadLink {
    /// The thread `link` names, if it is one of this app's links.
    fn parse(link: &str) -> Option<Self> {
        let rest = link.strip_prefix(notify::identity().scheme)?;
        let (daemon, id) = rest.strip_prefix("://")?.split_once("/thread/")?;
        let id = id.parse().ok()?;
        (!daemon.is_empty()).then(|| Self {
            daemon: daemon.to_owned(),
            thread_id: ThreadId::new(id),
        })
    }
}

impl fmt::Display for ThreadLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let scheme = notify::identity().scheme;
        write!(
            f,
            "{scheme}://{}/thread/{}",
            self.daemon,
            self.thread_id.get()
        )
    }
}

/// The host and port in the daemon's address `url`.
pub(crate) fn host_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.split('/').next().unwrap_or(rest)
}

/// How often to look again for the app that takes the links, if there is one
/// but it did not take this.
#[cfg(windows)]
const TRIES: usize = 3;

/// Follow `link`: hand it to the running app. If none runs, returns how to
/// start an installed build at its thread. A development build is not to
/// start, as Windows would start it away from its working directory, where
/// its `.dev` is. Nor does anything for a link that names no thread of the
/// daemon the app connects to unless told otherwise.
///
/// Call it before [`crate::logging::init`], which ends the running app's
/// log.
pub fn follow(link: &str) -> Option<Start> {
    let link = ThreadLink::parse(link)?;
    #[cfg(windows)]
    for _ in 0..TRIES {
        if crate::handover::hand_over(&link) {
            return None;
        }
        let start = start_at(&link)?;
        match crate::handover::Links::take(&link.daemon) {
            Ok(links) if links.first => {
                return Some(Start {
                    links: Some(links),
                    ..start
                });
            }
            // Another click started the app just now.
            Ok(_) => {}
            Err(_) => break,
        }
    }
    start_at(&link)
}

/// How to start this build at the thread of `link`, if it is to.
fn start_at(link: &ThreadLink) -> Option<Start> {
    oneiric_install::running_installed()
        .then(|| at_default(link))
        .flatten()
        .map(|thread_id| Start {
            open: Some(thread_id),
            ..Start::on(DEFAULT_DAEMON.to_owned())
        })
}

/// The thread of `link`, if its daemon is the one the app connects to
/// unless told otherwise.
fn at_default(link: &ThreadLink) -> Option<ThreadId> {
    (link.daemon == host_of(DEFAULT_DAEMON)).then_some(link.thread_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(daemon: &str, id: u64) -> ThreadLink {
        ThreadLink {
            daemon: daemon.into(),
            thread_id: ThreadId::new(id),
        }
    }

    #[test]
    fn a_link_names_a_thread_of_one_daemon() {
        let link = link("127.0.0.1:7878", 42);
        assert_eq!(link.to_string(), "oneiric-dev://127.0.0.1:7878/thread/42");
        assert_eq!(ThreadLink::parse(&link.to_string()), Some(link));
    }

    #[test]
    fn anything_else_is_no_link() {
        for text in [
            "",
            "https://127.0.0.1:7878/thread/42",
            "oneiric-dev://127.0.0.1:7878",
            "oneiric-dev:///thread/42",
            "oneiric-dev://127.0.0.1:7878/thread/",
            "oneiric-dev://127.0.0.1:7878/thread/x",
            "oneiric-dev://127.0.0.1:7878/thread/42?x=1",
        ] {
            assert_eq!(ThreadLink::parse(text), None, "{text}");
        }
    }

    #[test]
    fn a_daemons_host_is_the_part_of_its_address_that_is_connected_to() {
        assert_eq!(host_of(DEFAULT_DAEMON), "127.0.0.1:7878");
        assert_eq!(host_of("ws://127.0.0.1:1"), "127.0.0.1:1");
    }

    /// A link is anyone's to make: one that names another daemon opens
    /// neither that daemon's thread nor the one here with its number.
    #[test]
    fn a_link_to_another_daemon_opens_no_thread() {
        let id = Some(ThreadId::new(42));
        assert_eq!(at_default(&link("127.0.0.1:7878", 42)), id);
        assert_eq!(at_default(&link("evil.example:7878", 42)), None);
    }
}
