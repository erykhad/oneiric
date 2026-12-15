# Glossary

- **Daemon (`oneiricd`)**: the process that owns all execution and state.
- **Client**: anything that speaks the protocol to the daemon (desktop app, iOS
  app, tests). Clients render data; they do not decide.
- **Thread**: one conversation with a coding agent, with its own history.
- **Turn**: one prompt to a provider and everything it produces until it ends.
- **Provider**: a coding agent backend (Claude Code, Codex, an ACP agent).
- **Adapter**: code that maps one provider's protocol onto canonical provider events.
- **Capability**: something a provider can really do (interrupt, approvals,
  resume). Declared, never emulated.
- **Command**: a request to change state; may be rejected.
- **Event**: a committed fact; never rejected once stored.
- **Decide**: the pure function from state and command to events.
- **Projection**: state derived by applying events in order.
- **Seq**: an event's position in the log, starting at 1.
- **Log id**: identity of one event log, fixed when its database is created. A
  seq means something only together with its log id.
- **Resume**: reconnecting with the log id and last seq seen so the daemon
  replays the gap.
- **Reset**: the daemon's answer to a resume point outside its log; the client
  discards its state and receives the whole log again.
- **Replay provider**: a fake provider that replays a recorded transcript.
- **Golden transcript**: a recorded protocol exchange that every client's tests replay.
- **Thread list event**: what the thread list view emits (`ThreadListEvent`,
  GPUI's `EventEmitter`) instead of talking to the daemon; the root view
  subscribes and forwards `Submit` to its connection thread.
- **Root view (`AppView`)**: the desktop window's top view; owns the thread
  list, the connection's command sender, the subscription and the update task.
- **Selector**: the stable name of an element a user can act on
  (`new-thread-button`); tests and the automation surface find elements by
  it, and it is the element's accessibility id (UIA `AutomationId`).
- **Tag**: an element's selector, AccessKit role and label, applied in one
  place (`Accessible::tagged`) to the accessibility tree, the debug selector
  and the element registry.
- **Gallery**: the binary that renders one UI component from fixtures, optionally to a PNG.
