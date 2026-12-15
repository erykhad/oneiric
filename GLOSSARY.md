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
- **Resume**: reconnecting with the last seq seen so the daemon replays the gap.
- **Replay provider**: a fake provider that replays a recorded transcript.
- **Golden transcript**: a recorded protocol exchange that every client's tests replay.
- **Gallery**: the binary that renders one UI component from fixtures, optionally to a PNG.
