//! Handing a link to the app that already runs, over a named pipe: Windows
//! starts a program for each link that is opened, and that one passes it on
//! and ends. There is a pipe for each user, build and daemon, so a link
//! reaches the app that shows its thread.
//!
//! Another account on the machine could make the pipe first, or keep it
//! busy, and clicks would do nothing; it would learn a thread's number. The
//! daemon itself, on a loopback port without a login, is open to it anyway.

use std::io;
use std::time::Duration;

use oneiric_protocol::ThreadId;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeServer, ServerOptions};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::time::{sleep, timeout};

use crate::link::ThreadLink;
use crate::notify;

/// How long either end waits for the other.
const PATIENCE: Duration = Duration::from_secs(2);

/// How often to look whether another app gave the pipe up.
const RETRY_AFTER: Duration = Duration::from_secs(2);

/// How soon to try again while the app takes another link.
const BUSY_RETRY: Duration = Duration::from_millis(20);
const ERROR_PIPE_BUSY: i32 = 231;

/// What the app answers once it has a link.
const TAKEN: u8 = 1;

/// The pipe of the app connected to the daemon at `daemon` (host and port).
fn pipe_name(daemon: &str) -> String {
    let user = std::env::var("USERNAME").unwrap_or_default();
    let name = format!("{}-{user}-{daemon}", notify::identity().app_id);
    // A pipe's name has no `\`, which a link may well say.
    format!(r"\\.\pipe\{}", name.replace('\\', "_"))
}

/// Give `link` to the running app that shows its thread. False if none
/// took it.
///
/// Not from within an async runtime: it blocks.
pub(crate) fn hand_over(link: &ThreadLink) -> bool {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    let given = runtime.and_then(|runtime| {
        runtime.block_on(async {
            timeout(PATIENCE, give(link))
                .await
                .map_err(io::Error::from)?
        })
    });
    if let Err(err) = &given {
        tracing::debug!("no running app took the link: {err}");
    }
    given.is_ok()
}

async fn give(link: &ThreadLink) -> io::Result<()> {
    let name = pipe_name(&link.daemon);
    let mut pipe = loop {
        match ClientOptions::new().open(&name) {
            Ok(pipe) => break pipe,
            Err(err) if err.raw_os_error() == Some(ERROR_PIPE_BUSY) => sleep(BUSY_RETRY).await,
            Err(err) => return Err(err),
        }
    };
    // The click let this program come to the front; the app is what should.
    if let Err(err) = winsafe::AllowSetForegroundWindow(None) {
        tracing::debug!("the app may stay behind other windows: {err}");
    }
    pipe.write_u64_le(link.thread_id.get()).await?;
    pipe.read_u8().await?;
    Ok(())
}

/// The links to one daemon's threads that are handed to this app. Taking
/// them ends when this is dropped.
pub(crate) struct Links {
    /// The threads they are to.
    pub(crate) opened: UnboundedReceiver<ThreadId>,
    /// This app takes them from the start: no other was there.
    pub(crate) first: bool,
}

impl Links {
    /// Take the links to threads of the daemon at `daemon` (host and port)
    /// from now on, on a thread of their own: they wait in `opened` until
    /// there is a window to show them. While another app takes them, wait
    /// until it is gone.
    pub(crate) fn take(daemon: &str) -> io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let name = pipe_name(daemon);
        // Before this returns, so that no other program finds nobody here.
        let pipe = {
            let _in_runtime = runtime.enter();
            create(&name)
        };
        let first = pipe.is_ok();
        let (sender, opened) = unbounded_channel();
        std::thread::Builder::new()
            .name("oneiric-links".into())
            .spawn(move || runtime.block_on(take_links(&name, pipe, sender)))?;
        Ok(Self { opened, first })
    }
}

/// Make the pipe `name`, unless there is one.
fn create(name: &str) -> io::Result<NamedPipeServer> {
    ServerOptions::new().first_pipe_instance(true).create(name)
}

/// Send the thread of each link that comes through `pipe` to `opened`. If
/// it could not be made, or breaks, make it again. Returns when `opened` is
/// closed.
async fn take_links(
    name: &str,
    mut pipe: io::Result<NamedPipeServer>,
    opened: UnboundedSender<ThreadId>,
) {
    loop {
        let served = match pipe {
            Ok(mut pipe) => serve(&mut pipe, &opened).await,
            Err(err) => Err(err),
        };
        match served {
            Ok(()) => return,
            Err(err) => tracing::debug!("not taking links to threads: {err}"),
        }
        tokio::select! {
            () = opened.closed() => return,
            () = sleep(RETRY_AFTER) => {}
        }
        pipe = create(name);
    }
}

/// Take one link after another from `pipe`, until `opened` is closed.
async fn serve(pipe: &mut NamedPipeServer, opened: &UnboundedSender<ThreadId>) -> io::Result<()> {
    loop {
        tokio::select! {
            () = opened.closed() => return Ok(()),
            connected = pipe.connect() => connected?,
        }
        match timeout(PATIENCE, take(pipe, opened)).await {
            Ok(Ok(())) => {}
            Ok(Err(err)) => tracing::debug!("a link was not handed over: {err}"),
            Err(_) => tracing::debug!("a link was not handed over in time"),
        }
        pipe.disconnect()?;
    }
}

async fn take(pipe: &mut NamedPipeServer, opened: &UnboundedSender<ThreadId>) -> io::Result<()> {
    let id = pipe.read_u64_le().await?;
    if opened.send(ThreadId::new(id)).is_err() {
        // The window is gone: the other end starts the app again.
        return Err(io::ErrorKind::ConnectionAborted.into());
    }
    pipe.write_u8(TAKEN).await?;
    // Until the other end has hung up: disconnecting drops what it has not
    // read yet.
    let _ = pipe.read_u8().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    /// A link to a daemon of this test's own.
    fn link(test: &str, id: u64) -> ThreadLink {
        ThreadLink {
            daemon: format!("{test}-{}", std::process::id()),
            thread_id: ThreadId::new(id),
        }
    }

    /// An app has the pipe before it has a window, and keeps what comes
    /// meanwhile.
    #[test]
    fn a_starting_app_takes_one_link_after_another() {
        let mut links = Links::take(&link("after-another", 0).daemon).unwrap();
        assert!(links.first);
        for id in [42, 7] {
            assert!(hand_over(&link("after-another", id)));
        }
        assert_eq!(links.opened.blocking_recv(), Some(ThreadId::new(42)));
        assert_eq!(links.opened.blocking_recv(), Some(ThreadId::new(7)));
    }

    #[test]
    fn with_no_app_running_nobody_takes_a_link() {
        assert!(!hand_over(&link("nobody", 1)));
    }

    #[test]
    fn the_app_of_another_daemon_does_not_take_a_link() {
        let mut links = Links::take(&link("one", 1).daemon).unwrap();
        assert!(!hand_over(&link("another", 2)));
        assert!(links.opened.try_recv().is_err());
    }

    /// Two apps on one daemon: the second takes the links once the first is
    /// gone.
    #[test]
    fn the_next_app_takes_links_when_the_first_closes() {
        let link = link("next", 5);
        let mut first = Links::take(&link.daemon).unwrap();
        let mut second = Links::take(&link.daemon).unwrap();
        assert!(!second.first);
        assert!(hand_over(&link));
        assert_eq!(first.opened.blocking_recv(), Some(link.thread_id));
        assert!(second.opened.try_recv().is_err());

        drop(first);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !hand_over(&link) {
            assert!(Instant::now() < deadline, "the second never took over");
            std::thread::sleep(BUSY_RETRY);
        }
        assert_eq!(second.opened.blocking_recv(), Some(link.thread_id));
    }
}
