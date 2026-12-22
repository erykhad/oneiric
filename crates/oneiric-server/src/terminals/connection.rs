//! What a connection does with terminals: it follows one thread's, and
//! passes on what its client asks of them.

use std::collections::HashMap;

use oneiric_core::{DecideError, TerminalPlace, ThreadId};
use oneiric_engine::EngineError;
use oneiric_protocol::ServerMessage;
use oneiric_protocol::terminal::{TerminalId, WireBlock, WireOpenTerminal, WireTerminalCount};
use oneiric_pty::Size;
use tokio::sync::broadcast;

use super::{Refusal, What};
use crate::{Connection, ConnectionError, wire};

/// The most text one message carries when several outputs go together.
const MOST_TOGETHER: usize = 256 * 1024;

/// The thread whose terminals a connection follows.
pub(crate) struct Following {
    thread_id: ThreadId,
    changes: broadcast::Receiver<What>,
    /// They are open: they could be when the thread was last looked at.
    open: bool,
    /// Each terminal's last output its client has.
    seen: HashMap<u64, u64>,
}

/// Completes when something comes for the followed thread's terminals
/// (never, while none are followed), with all there is by then; `None`
/// when the connection fell behind.
pub(crate) async fn changed(following: &mut Option<Following>) -> Option<Vec<What>> {
    let Some(following) = following else {
        return std::future::pending().await;
    };
    match following.changes.recv().await {
        Ok(first) => gathered(first, &mut following.changes),
        Err(broadcast::error::RecvError::Lagged(_)) => None,
        // Told no more: nobody is left to change them.
        Err(broadcast::error::RecvError::Closed) => std::future::pending().await,
    }
}

/// `first` and what came after it by now, as far as it goes in a message;
/// `None` if something was lost in between.
fn gathered(first: What, more: &mut broadcast::Receiver<What>) -> Option<Vec<What>> {
    use broadcast::error::TryRecvError;
    let length = |change: &What| match change {
        What::Output { text, .. } => text.len(),
        What::List | What::Screen { .. } => 0,
    };
    let mut text = length(&first);
    let mut changes = vec![first];
    while text <= MOST_TOGETHER {
        match more.try_recv() {
            Ok(change) => {
                text += length(&change);
                changes.push(change);
            }
            // Told of once: the next look would go on after the gap.
            Err(TryRecvError::Lagged(_)) => return None,
            Err(TryRecvError::Empty | TryRecvError::Closed) => break,
        }
    }
    Some(changes)
}

impl Connection {
    /// Follow `thread_id`'s terminals: open the ones kept, then send the
    /// list and what each shows.
    pub(crate) async fn follow_terminals(
        &mut self,
        thread_id: Option<ThreadId>,
    ) -> Result<(), ConnectionError> {
        let Some(thread_id) = thread_id else {
            self.following_terminals = None;
            return Ok(());
        };
        // Listened to first, so nothing falls between.
        let changes = self.terminals.changes(thread_id);
        let place = self.terminal_place(thread_id).await?;
        let mut open = place.is_ok();
        if let Ok(place) = place {
            let terminals = self.terminals.clone();
            blocking(move || terminals.open_thread(thread_id, &place)).await?;
            // It may have been archived or deleted while they opened.
            open = self.terminals.settle(&self.engine, thread_id).await;
        }
        self.following_terminals = Some(Following {
            thread_id,
            changes,
            open,
            seen: HashMap::new(),
        });
        self.send_terminals(thread_id).await?;
        let terminals = self.terminals.clone();
        for terminal in blocking(move || terminals.list(thread_id)).await? {
            self.send_screen(terminal.terminal_id.get()).await?;
        }
        Ok(())
    }

    /// The followed thread's row changed: its terminals can open now if
    /// they could not before (its worktree is ready, or it is no longer
    /// archived), and not after it was archived.
    pub(crate) async fn terminals_thread_changed(
        &mut self,
        thread_id: ThreadId,
    ) -> Result<(), ConnectionError> {
        let Some(following) = &self.following_terminals else {
            return Ok(());
        };
        if following.thread_id != thread_id {
            return Ok(());
        }
        let was_open = following.open;
        let open = self.terminal_place(thread_id).await?.is_ok();
        if open && !was_open {
            return self.follow_terminals(Some(thread_id)).await;
        }
        if let Some(following) = &mut self.following_terminals {
            following.open = open;
        }
        Ok(())
    }

    /// Send on what changed in the followed thread's terminals: outputs of
    /// one terminal in a row go together, and the list once, after them.
    pub(crate) async fn terminals_changed(
        &mut self,
        changes: Option<Vec<What>>,
    ) -> Result<(), ConnectionError> {
        let Some(following) = &self.following_terminals else {
            return Ok(());
        };
        let thread_id = following.thread_id;
        let Some(changes) = changes else {
            return self.follow_terminals(Some(thread_id)).await;
        };
        let mut list = false;
        let mut wrote = false;
        let mut together: Option<(u64, String, Vec<WireBlock>, bool)> = None;
        for change in changes {
            match change {
                What::List => list = true,
                What::Screen { id } => {
                    self.send_output(together.take()).await?;
                    // Where it is listed first: a client knows a screen by
                    // its terminal.
                    self.send_terminals(thread_id).await?;
                    self.send_screen(id).await?;
                }
                What::Output {
                    id,
                    seq,
                    text,
                    blocks,
                    bell,
                } => {
                    let seen = self
                        .following_terminals
                        .as_mut()
                        .and_then(|following| following.seen.get_mut(&id));
                    // In the screen the client got, or of a terminal it
                    // has not got yet.
                    let Some(seen) = seen.filter(|seen| **seen < seq) else {
                        continue;
                    };
                    if seq > *seen + 1 {
                        // What came between was lost: all of it again.
                        return self.follow_terminals(Some(thread_id)).await;
                    }
                    *seen = seq;
                    // A command that ended, or an agent that asks for the
                    // user, may have changed files.
                    wrote |= bell
                        || blocks.iter().any(|block| {
                            matches!(
                                block.state,
                                oneiric_protocol::terminal::WireBlockState::Finished { .. }
                            )
                        });
                    match &mut together {
                        Some((last, all, changed, rang)) if *last == id => {
                            all.push_str(&text);
                            changed.retain(|old| blocks.iter().all(|new| new.id != old.id));
                            changed.extend(blocks);
                            *rang |= bell;
                        }
                        _ => {
                            self.send_output(together.take()).await?;
                            together = Some((id, text, blocks, bell));
                        }
                    }
                }
            }
        }
        self.send_output(together).await?;
        if list {
            self.send_terminals(thread_id).await?;
        }
        let watched = self
            .transcript
            .as_ref()
            .map(|following| following.thread_id);
        if wrote && watched == Some(thread_id) {
            self.read_git_status();
        }
        Ok(())
    }

    async fn send_output(
        &mut self,
        output: Option<(u64, String, Vec<WireBlock>, bool)>,
    ) -> Result<(), ConnectionError> {
        let Some((id, text, blocks, bell)) = output else {
            return Ok(());
        };
        self.send(&ServerMessage::TerminalOutput {
            terminal_id: TerminalId::new(id),
            text,
            blocks,
            bell,
        })
        .await
    }

    async fn send_terminals(&mut self, thread_id: ThreadId) -> Result<(), ConnectionError> {
        let terminals = self.terminals.clone();
        let terminals = blocking(move || terminals.list(thread_id)).await?;
        self.send(&ServerMessage::Terminals {
            thread_id: wire::thread_id_to_wire(thread_id),
            terminals,
        })
        .await
    }

    /// Send how many terminals each thread has open.
    pub(crate) async fn send_terminal_counts(&mut self) -> Result<(), ConnectionError> {
        let counts = self
            .terminal_counts
            .borrow_and_update()
            .iter()
            .map(|(thread_id, count)| WireTerminalCount {
                thread_id: wire::thread_id_to_wire(*thread_id),
                count: *count,
            })
            .collect();
        self.send(&ServerMessage::TerminalCounts { counts }).await
    }

    async fn send_screen(&mut self, id: u64) -> Result<(), ConnectionError> {
        let terminals = self.terminals.clone();
        let Some(shown) = blocking(move || terminals.screen(id)).await? else {
            return Ok(());
        };
        if let Some(following) = &mut self.following_terminals {
            following.seen.insert(id, shown.seq);
        }
        self.send(&ServerMessage::TerminalScreen {
            terminal_id: TerminalId::new(id),
            cols: shown.size.cols,
            rows: shown.size.rows,
            scrollback: u32::try_from(shown.scrollback).unwrap_or(u32::MAX),
            text: shown.text,
            blocks: shown.blocks,
        })
        .await
    }

    pub(crate) async fn open_terminal(
        &mut self,
        request_id: u64,
        thread_id: ThreadId,
        what: WireOpenTerminal,
        beside: Option<TerminalId>,
        size: Size,
    ) -> Result<(), ConnectionError> {
        let opened = match self.terminal_place(thread_id).await? {
            Err(why) => Err(Refusal::Rejected(why.to_string())),
            Ok(place) => {
                let terminals = self.terminals.clone();
                let opened = blocking(move || {
                    let beside = beside.map(TerminalId::get);
                    terminals.open(thread_id, &place, what, beside, size)
                })
                .await?;
                // It may have been archived or deleted meanwhile.
                self.terminals.settle(&self.engine, thread_id).await;
                opened
            }
        };
        self.send(&match opened {
            Ok(id) => ServerMessage::TerminalOpened {
                request_id,
                terminal_id: TerminalId::new(id),
            },
            Err(why) => refused(request_id, why),
        })
        .await
    }

    pub(crate) fn terminal_input(&self, id: TerminalId, text: String) {
        self.terminals.input(id.get(), text);
    }

    pub(crate) async fn resize_terminal(
        &mut self,
        id: TerminalId,
        size: Size,
    ) -> Result<(), ConnectionError> {
        let terminals = self.terminals.clone();
        blocking(move || terminals.resize(id.get(), size)).await
    }

    pub(crate) async fn clear_terminal(&mut self, id: TerminalId) -> Result<(), ConnectionError> {
        let terminals = self.terminals.clone();
        blocking(move || terminals.clear(id.get())).await
    }

    pub(crate) async fn restart_terminal(&mut self, id: TerminalId) -> Result<(), ConnectionError> {
        let Some(thread_id) = self.terminals.thread_of(id.get()) else {
            return Ok(());
        };
        // One that cannot be open any more closes by itself.
        let Ok(place) = self.terminal_place(thread_id).await? else {
            return Ok(());
        };
        let terminals = self.terminals.clone();
        blocking(move || {
            // The terminal says why, where the user looks.
            let _ = terminals.restart(id.get(), &place, None);
        })
        .await
    }

    pub(crate) async fn locate_file(
        &mut self,
        request_id: u64,
        thread_id: ThreadId,
        terminal: Option<TerminalId>,
        written: String,
    ) -> Result<(), ConnectionError> {
        let reply = match self.terminal_place(thread_id).await? {
            Err(why) => refused(request_id, Refusal::Rejected(why.to_string())),
            Ok(place) => {
                let terminals = self.terminals.clone();
                let terminal = terminal.map(TerminalId::get);
                let file = blocking(move || terminals.locate(&place, terminal, &written)).await?;
                ServerMessage::FileLocated { request_id, file }
            }
        };
        self.send(&reply).await
    }

    pub(crate) async fn close_terminals(
        &mut self,
        request_id: u64,
        terminal_ids: Vec<TerminalId>,
        ask: bool,
    ) -> Result<(), ConnectionError> {
        let terminals = self.terminals.clone();
        let reply = blocking(move || {
            let mut running = terminal_ids.clone();
            running.retain(|id| ask && terminals.runs_something(id.get()));
            if running.is_empty() {
                for id in &terminal_ids {
                    terminals.close(id.get());
                }
            }
            ServerMessage::TerminalsClosed {
                request_id,
                terminal_ids,
                running,
            }
        })
        .await?;
        self.send(&reply).await
    }

    pub(crate) async fn read_scripts(
        &mut self,
        thread_id: ThreadId,
    ) -> Result<(), ConnectionError> {
        let read = match self.terminal_place(thread_id).await? {
            Err(why) => Err(Refusal::Rejected(why.to_string())),
            Ok(place) => {
                let terminals = self.terminals.clone();
                blocking(move || terminals.scripts(&place)).await?
            }
        };
        let (scripts, problem) = match read {
            Ok(scripts) => (scripts, None),
            Err(Refusal::Rejected(why) | Refusal::Failed(why)) => (Vec::new(), Some(why)),
        };
        self.send(&ServerMessage::Scripts {
            thread_id: wire::thread_id_to_wire(thread_id),
            scripts,
            problem,
        })
        .await
    }

    pub(crate) async fn edit_scripts(
        &mut self,
        request_id: u64,
        thread_id: ThreadId,
    ) -> Result<(), ConnectionError> {
        let file = match self.terminal_place(thread_id).await? {
            Err(why) => Err(Refusal::Rejected(why.to_string())),
            Ok(place) => {
                let terminals = self.terminals.clone();
                blocking(move || terminals.edit_scripts(&place)).await?
            }
        };
        self.send(&match file {
            Ok(path) => ServerMessage::ScriptsFile {
                request_id,
                path: path.to_string_lossy().into_owned(),
            },
            Err(why) => refused(request_id, why),
        })
        .await
    }

    async fn terminal_place(
        &mut self,
        thread_id: ThreadId,
    ) -> Result<Result<TerminalPlace, DecideError>, ConnectionError> {
        self.engine
            .terminal_place(thread_id)
            .await
            .map_err(ConnectionError::Engine)
    }
}

fn refused(request_id: u64, why: Refusal) -> ServerMessage {
    match why {
        Refusal::Rejected(reason) => ServerMessage::Rejected { request_id, reason },
        Refusal::Failed(reason) => ServerMessage::Failed { request_id, reason },
    }
}

/// Run `work`, which starts programs or reads files, off the async
/// threads. One that panicked closes the connection, whose client then
/// looks again.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, ConnectionError> {
    tokio::task::spawn_blocking(work).await.map_err(|err| {
        tracing::error!(%err, "a terminal request did not finish");
        ConnectionError::Engine(EngineError::Stopped)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output(seq: u64) -> What {
        What::Output {
            id: 1,
            seq,
            text: "x".repeat(MOST_TOGETHER / 2),
            blocks: Vec::new(),
            bell: false,
        }
    }

    #[test]
    fn what_is_lost_between_two_outputs_is_noticed() {
        let (sender, mut receiver) = broadcast::channel(2);
        sender.send(output(1)).unwrap();
        sender.send(output(2)).unwrap();
        let first = receiver.try_recv().unwrap();
        // The program goes on while the first is taken.
        sender.send(output(3)).unwrap();
        sender.send(output(4)).unwrap();
        assert!(gathered(first, &mut receiver).is_none());
    }

    #[test]
    fn outputs_go_together_until_they_fill_a_message() {
        let (sender, mut receiver) = broadcast::channel(8);
        for seq in 2..=5 {
            sender.send(output(seq)).unwrap();
        }
        let together = gathered(output(1), &mut receiver).unwrap();
        assert_eq!(together.len(), 3);
        let first = receiver.try_recv().unwrap();
        assert_eq!(gathered(first, &mut receiver).unwrap().len(), 2);
    }
}
