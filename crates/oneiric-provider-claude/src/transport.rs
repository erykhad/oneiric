//! The seam between a session and `claude`: lines in, lines out. Over a
//! real process, threads move lines between its pipes and two channels;
//! in tests, the channels' other ends play a recording.

use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::sync::{Arc, Mutex, PoisonError};

use oneiric_process::ProcessTree;
use tokio::sync::mpsc;

/// How many of the last stderr lines a session keeps, to explain a
/// `claude` that exits early.
const STDERR_TAIL: usize = 20;

/// One end of a line transport. A session holds one; the other belongs to
/// the process's threads, or to a test.
pub(crate) struct Transport {
    /// Lines to write (no newline). Dropping every sender closes the
    /// other side's input (for a process, its stdin).
    pub(crate) outgoing: mpsc::UnboundedSender<String>,
    /// Lines read; ends when the other side closes (for a process, when
    /// its stdout does).
    pub(crate) incoming: mpsc::UnboundedReceiver<String>,
}

impl Transport {
    /// Two connected ends: what one sends, the other receives.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn pair() -> (Self, Self) {
        let (a_tx, a_rx) = mpsc::unbounded_channel();
        let (b_tx, b_rx) = mpsc::unbounded_channel();
        (
            Self {
                outgoing: a_tx,
                incoming: b_rx,
            },
            Self {
                outgoing: b_tx,
                incoming: a_rx,
            },
        )
    }
}

/// The last lines `claude` wrote to stderr.
#[derive(Debug, Clone, Default)]
pub(crate) struct StderrTail(Arc<Mutex<VecDeque<String>>>);

impl StderrTail {
    fn push(&self, line: String) {
        let mut tail = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if tail.len() == STDERR_TAIL {
            tail.pop_front();
        }
        tail.push_back(line);
    }

    pub(crate) fn lines(&self) -> Vec<String> {
        let tail = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        tail.iter().cloned().collect()
    }
}

/// Connect a transport to `tree`'s pipes, one thread each: a writer that
/// closes stdin once every sender is gone, a stdout reader that keeps
/// draining after the session stops listening (so `claude` never blocks
/// on a full pipe or dies of a broken one while it shuts down), and a
/// stderr reader that logs and keeps the last lines.
pub(crate) fn over_process(tree: &mut ProcessTree) -> io::Result<(Transport, StderrTail)> {
    let missing = || io::Error::other("the process's standard streams were not piped");
    let stdin = tree.take_stdin().ok_or_else(missing)?;
    let stdout = tree.take_stdout().ok_or_else(missing)?;
    let stderr = tree.take_stderr().ok_or_else(missing)?;
    let pid = tree.pid();

    let (outgoing, mut to_write) = mpsc::unbounded_channel::<String>();
    std::thread::Builder::new()
        .name(format!("claude-{pid}-stdin"))
        .spawn(move || {
            let mut stdin = stdin;
            while let Some(line) = to_write.blocking_recv() {
                let written = stdin
                    .write_all(line.as_bytes())
                    .and_then(|()| stdin.write_all(b"\n"))
                    .and_then(|()| stdin.flush());
                if let Err(err) = written {
                    tracing::debug!(pid, %err, "writing to claude failed");
                    break;
                }
            }
            // Dropping stdin closes it.
        })?;

    let (read_tx, incoming) = mpsc::unbounded_channel::<String>();
    std::thread::Builder::new()
        .name(format!("claude-{pid}-stdout"))
        .spawn(move || {
            for_each_line(stdout, |line| {
                // Once the session is gone, keep reading and drop the line.
                let _ = read_tx.send(line);
            });
        })?;

    let tail = StderrTail::default();
    let stderr_tail = tail.clone();
    std::thread::Builder::new()
        .name(format!("claude-{pid}-stderr"))
        .spawn(move || {
            for_each_line(stderr, |line| {
                tracing::debug!(pid, stderr = %line, "claude");
                stderr_tail.push(line);
            });
        })?;

    Ok((Transport { outgoing, incoming }, tail))
}

/// Call `f` with each non-empty line of `pipe` (without its line ending,
/// invalid UTF-8 replaced) until it closes or fails.
fn for_each_line(pipe: impl Read, mut f: impl FnMut(String)) {
    let mut reader = BufReader::new(pipe);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => return,
            Ok(_) => {
                let line = String::from_utf8_lossy(&buf);
                let line = line.trim_end_matches(['\r', '\n']);
                if !line.is_empty() {
                    f(line.to_owned());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_lose_their_endings_and_empty_ones_are_skipped() {
        let mut lines = Vec::new();
        for_each_line(&b"a\r\n\nb\n\xffc"[..], |line| lines.push(line));
        assert_eq!(lines, ["a", "b", "\u{fffd}c"]);
    }

    #[test]
    fn the_stderr_tail_keeps_the_last_lines() {
        let tail = StderrTail::default();
        for n in 0..STDERR_TAIL + 5 {
            tail.push(n.to_string());
        }
        let lines = tail.lines();
        assert_eq!(lines.len(), STDERR_TAIL);
        assert_eq!(lines[0], "5");
    }
}
