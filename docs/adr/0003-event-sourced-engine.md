# 0003: A single-threaded, event-sourced engine with a pure decider

Status: accepted (2026-12-15)

## Context

Agent orchestration interleaves user commands, provider events, git and
terminals. Ordering bugs and partial writes are the main risk, and agents
write most of the code, so the core must be easy to test without IO.

## Decision

One engine thread serializes commands. `oneiric_core::decide` is pure: state
plus command plus context (time, next ID) gives events or a rejection. The
store commits events in one SQLite transaction; the engine then applies them to
its projection and publishes them with their sequence numbers. Side effects
run from an outbox after commit and report back as commands; they never run
inside a decision or a transaction. How the outbox, the effect worker,
restarts and shutdown work: ADR 0008.

## Consequences

- Domain rules are unit-tested with no runtime, clock or database.
- Every client can resume from a sequence number.
- The log is rebuilt into the projection on start today; persisted projections
  and a bounded replay window come later, as in T3 Code.
