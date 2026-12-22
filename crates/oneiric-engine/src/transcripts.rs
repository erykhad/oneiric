//! Threads' transcripts, for clients (ADR 0011): a page of a thread's
//! turns read from the store, newest first, and each change to a turn as
//! its events are committed.
//!
//! The projection keeps no transcript (it would hold every turn of every
//! thread in memory). A page is folded from the thread's events when a
//! client asks for it; a live change is folded from the turn it changes,
//! which is kept for the threads whose turns changed since the engine
//! started (one turn each).

use std::collections::HashMap;

use oneiric_core::{
    Attachment, Changed, Entry, Event, TaskNames, ThreadId, Timestamp, TurnEnding, TurnTranscript,
    fold_turns, turn_of,
};
use oneiric_store::{Store, StoreError, StoredEvent};
use tokio::sync::broadcast;

/// How many turns a page holds, at most.
pub const PAGE_TURNS: usize = 20;

/// A page stops growing once it has read this many events, if it has
/// at least one whole turn: a turn with hundreds of tool calls is a page
/// of its own.
const PAGE_EVENTS: usize = 2_000;

/// Events read from the store at once while reading a page.
const READ_BATCH: usize = 500;

/// Some of a thread's turns, oldest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptPage {
    pub thread_id: ThreadId,
    /// The log's last event when the page was read: a change with a
    /// higher `seq` is newer than the page.
    pub seq: u64,
    pub turns: Vec<TurnTranscript>,
    /// Where the page before this one ends (pass it as `before`), or
    /// `None` if this page starts with the thread's first turn.
    pub earlier: Option<u64>,
}

/// A turn's own fields, as a change carries them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnHeader {
    pub turn: u64,
    pub prompt: Option<String>,
    pub attachments: Vec<Attachment>,
    pub started_at: Timestamp,
    pub stop_requested: bool,
    pub ending: Option<TurnEnding>,
}

impl From<&TurnTranscript> for TurnHeader {
    fn from(turn: &TurnTranscript) -> Self {
        Self {
            turn: turn.turn,
            prompt: turn.prompt.clone(),
            attachments: turn.attachments.clone(),
            started_at: turn.started_at,
            stop_requested: turn.stop_requested,
            ending: turn.ending.clone(),
        }
    }
}

/// One committed event's change to a thread's transcript: the turn as it
/// now is, and the entry it added or changed, if it did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptChange {
    pub thread_id: ThreadId,
    pub seq: u64,
    pub turn: TurnHeader,
    /// The entry's index in its turn, and the entry.
    pub entry: Option<(usize, Entry)>,
}

/// Read a page of `thread_id`'s turns: the newest ones before `before`
/// (from the newest turn, with `None`).
pub(crate) fn page(
    store: &Store,
    thread_id: ThreadId,
    before: Option<u64>,
) -> Result<TranscriptPage, StoreError> {
    let seq = store.latest_seq()?;
    // Read backwards until the page has enough turns.
    let mut newest_first: Vec<StoredEvent> = Vec::new();
    let mut turns = 0;
    let mut cursor = before;
    loop {
        let batch = store.thread_events_before(thread_id, cursor, READ_BATCH)?;
        let Some(last) = batch.last() else { break };
        cursor = Some(last.seq);
        let mut full = false;
        for stored in batch {
            let starts_turn = matches!(stored.event, Event::TurnStarted { .. });
            newest_first.push(stored);
            if starts_turn {
                turns += 1;
                if turns == PAGE_TURNS || newest_first.len() >= PAGE_EVENTS {
                    full = true;
                    break;
                }
            }
        }
        if full {
            break;
        }
    }
    // Only whole turns: drop what came before the oldest turn's start.
    while newest_first
        .last()
        .is_some_and(|stored| !matches!(stored.event, Event::TurnStarted { .. }))
    {
        newest_first.pop();
    }
    let earlier = newest_first.last().and_then(|oldest| match oldest.event {
        Event::TurnStarted { turn, .. } if turn > 1 => Some(oldest.seq),
        _ => None,
    });
    let turns = fold_turns(newest_first.iter().rev().map(|stored| &stored.event));
    Ok(TranscriptPage {
        thread_id,
        seq,
        turns,
        earlier,
    })
}

/// The turns live changes are folded from, and where they are published.
pub(crate) struct Transcripts {
    live: HashMap<ThreadId, Live>,
    changes: broadcast::Sender<TranscriptChange>,
}

/// A thread's latest turn, and the tasks its turns started since the
/// engine started.
struct Live {
    turn: TurnTranscript,
    tasks: TaskNames,
}

impl Transcripts {
    pub(crate) fn new(changes: broadcast::Sender<TranscriptChange>) -> Self {
        Self {
            live: HashMap::new(),
            changes,
        }
    }

    /// The event at `seq` was committed (and is in `store`): publish what
    /// it changed in its thread's transcript.
    pub(crate) fn committed(&mut self, store: &Store, seq: u64, event: &Event) {
        let oneiric_core::Subject::Thread(thread_id) = event.subject() else {
            return;
        };
        if matches!(event, Event::ThreadDeleted { .. }) {
            self.live.remove(&thread_id);
            return;
        }
        let Some(turn) = turn_of(event) else { return };
        let changed = match event {
            Event::TurnStarted {
                text,
                attachments,
                started_at,
                ..
            } => {
                let tasks = self
                    .live
                    .remove(&thread_id)
                    .map(|live| live.tasks)
                    .unwrap_or_default();
                let mut live = Live {
                    turn: TurnTranscript::started(
                        turn,
                        text.clone(),
                        attachments.clone(),
                        *started_at,
                    ),
                    tasks,
                };
                live.tasks.learn(event);
                self.live.insert(thread_id, live);
                Changed::Turn
            }
            _ => match self.live.get_mut(&thread_id) {
                Some(live) if live.turn.turn == turn => {
                    live.tasks.learn(event);
                    live.turn.apply(event, &live.tasks)
                }
                _ => self.load(store, thread_id, turn, seq, event),
            },
        };
        let Some(live) = self.live.get(&thread_id) else {
            return;
        };
        let entry = match changed {
            Changed::Nothing => return,
            Changed::Turn => None,
            Changed::Entry(index) => live
                .turn
                .entries
                .get(index)
                .map(|entry| (index, entry.clone())),
        };
        // No subscribers is fine: a client reads a page when it watches.
        let _ = self.changes.send(TranscriptChange {
            thread_id,
            seq,
            turn: TurnHeader::from(&live.turn),
            entry,
        });
    }
}

impl Transcripts {
    /// A turn this engine has not followed (it began before the engine
    /// started): fold it from the store up to the event just committed
    /// (at `seq`), then that event.
    fn load(
        &mut self,
        store: &Store,
        thread_id: ThreadId,
        turn: u64,
        seq: u64,
        event: &Event,
    ) -> Changed {
        match load_turn(store, thread_id, turn, seq) {
            Ok(Some(loaded)) => {
                let mut live = Live {
                    turn: loaded,
                    tasks: TaskNames::default(),
                };
                live.tasks.learn(event);
                let changed = live.turn.apply(event, &live.tasks);
                self.live.insert(thread_id, live);
                changed
            }
            Ok(None) => Changed::Nothing,
            Err(error) => {
                tracing::warn!(%error, thread = %thread_id, turn, "could not read a turn's transcript");
                Changed::Nothing
            }
        }
    }
}

/// Turn `turn` of `thread_id`, folded from its events before `before`.
fn load_turn(
    store: &Store,
    thread_id: ThreadId,
    turn: u64,
    before: u64,
) -> Result<Option<TurnTranscript>, StoreError> {
    let mut newest_first = Vec::new();
    let mut cursor = Some(before);
    loop {
        let batch = store.thread_events_before(thread_id, cursor, READ_BATCH)?;
        let Some(last) = batch.last() else {
            return Ok(None);
        };
        cursor = Some(last.seq);
        for stored in batch {
            let started = matches!(stored.event, Event::TurnStarted { turn: t, .. } if t == turn);
            newest_first.push(stored.event);
            if started {
                let folded = fold_turns(newest_first.iter().rev());
                return Ok(folded.into_iter().find(|t| t.turn == turn));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use oneiric_core::{ItemKind, TranscriptItem, TurnOutcome};

    use super::*;

    const THREAD: ThreadId = ThreadId::new(1);

    fn at(ms: u64) -> Timestamp {
        Timestamp::from_millis(ms)
    }

    fn started(turn: u64) -> Event {
        Event::TurnStarted {
            attachments: Vec::new(),
            thread_id: THREAD,
            turn,
            text: Some(format!("message {turn}")),
            started_at: at(turn),
        }
    }

    fn text(turn: u64, text: &str) -> Event {
        Event::TranscriptRecorded {
            thread_id: THREAD,
            turn,
            item: TranscriptItem::main(ItemKind::Text { text: text.into() }),
        }
    }

    fn ended(turn: u64) -> Event {
        Event::TurnEnded {
            model: None,
            thread_id: THREAD,
            turn,
            outcome: TurnOutcome::Completed,
            reply: None,
            usage: None,
            ended_at: at(turn),
        }
    }

    fn store_with(turns: u64) -> Store {
        let mut store = Store::open_in_memory().unwrap();
        let mut events = vec![Event::ThreadCreated {
            thread_id: THREAD,
            project_id: None,
            title: "t".into(),
            created_at: at(0),
            created_by: None,
        }];
        for turn in 1..=turns {
            events.extend([started(turn), text(turn, "reply"), ended(turn)]);
        }
        store.append(at(1), &events).unwrap();
        store
    }

    #[test]
    fn the_first_page_is_the_newest_turns_and_says_where_the_next_ends() {
        let store = store_with(PAGE_TURNS as u64 + 5);
        let first = page(&store, THREAD, None).unwrap();
        assert_eq!(first.turns.len(), PAGE_TURNS);
        assert_eq!(first.turns[0].turn, 6);
        assert_eq!(first.turns.last().unwrap().turn, PAGE_TURNS as u64 + 5);
        let second = page(&store, THREAD, first.earlier).unwrap();
        assert_eq!(
            second.turns.iter().map(|t| t.turn).collect::<Vec<_>>(),
            [1, 2, 3, 4, 5]
        );
        assert_eq!(second.earlier, None);
    }

    #[test]
    fn a_thread_with_no_turns_has_an_empty_page() {
        let store = store_with(0);
        let page = page(&store, THREAD, None).unwrap();
        assert!(page.turns.is_empty());
        assert_eq!(page.earlier, None);
    }

    #[test]
    fn each_committed_event_publishes_its_change_to_the_turn() {
        let mut store = store_with(1);
        let (sender, mut changes) = broadcast::channel(16);
        let mut transcripts = Transcripts::new(sender);
        let mut commit = |store: &mut Store, event: Event| {
            let seq = store.append(at(5), std::slice::from_ref(&event)).unwrap()[0];
            transcripts.committed(store, seq, &event);
        };
        commit(&mut store, started(2));
        commit(&mut store, text(2, "hello"));
        let first = changes.try_recv().unwrap();
        assert_eq!((first.turn.turn, first.entry), (2, None));
        let second = changes.try_recv().unwrap();
        assert_eq!(
            second.entry,
            Some((
                0,
                Entry::Text {
                    text: "hello".into()
                }
            ))
        );
    }

    #[test]
    fn a_turn_begun_before_the_engine_started_is_read_from_the_store() {
        let mut store = store_with(0);
        store.append(at(1), &[started(1), text(1, "one")]).unwrap();
        let (sender, mut changes) = broadcast::channel(16);
        let mut transcripts = Transcripts::new(sender);
        let event = text(1, "two");
        let seq = store.append(at(2), std::slice::from_ref(&event)).unwrap()[0];
        transcripts.committed(&store, seq, &event);
        let change = changes.try_recv().unwrap();
        assert_eq!(change.entry, Some((1, Entry::Text { text: "two".into() })));
    }
}
