---
name: rust-slice
description: Implements one behaviour in the oneiric Rust workspace test-first (red, green, refactor) and proves it with just check. Use when adding or changing behaviour in any crates/oneiric-* crate.
---

# Implementing one slice in Rust

One slice = one behaviour you can demonstrate end to end. If the ticket holds
more than one, stop and split it.

## Loop

1. Find the crate that owns the behaviour (see `docs/ARCHITECTURE.md`). Do not
   put code in a crate because it is convenient; follow the ownership rules.
2. **Red.** Write the test first and run it:
   `just test -p <crate> <test_name>`. Confirm it fails for the reason you
   expect. A test that passes before the change proves nothing.
   - Domain rules: unit test in `oneiric-core` against `decide`/`apply`.
   - Anything a client can observe: a protocol-boundary test in
     `crates/oneiric-client/tests/it/` using `oneiric_server::test_support::TestDaemon`.
   - UI: a view-model test in `oneiric-ui`, then `just gallery <component>`.
3. **Green.** Make it pass with the smallest change. Use `cargo check -p <crate>`
   as the inner loop; it is much faster than a test run.
4. **Refactor** while green. Keep public APIs narrow.
5. **Prove it.** Run `just check -p <crate>` for each crate you changed, and for
   the crates that use it if you changed a shared one. Paste the summary lines
   in your reply.

## Snapshots (insta)

Protocol and schema tests use insta snapshots. A changed snapshot is a changed
contract. When a snapshot test fails:

1. Run `just snapshots` (or look for `*.snap.new` files) and read each diff.
2. Accept only diffs you can explain from the change you made, by replacing the
   `.snap` with the `.snap.new` content. Never accept blindly.
3. Mention every accepted snapshot change in your summary.

## Rules

- Never edit or delete a failing test to make it pass. If the test is wrong,
  say why and ask.
- No `unwrap`/`expect` outside tests; return errors. Clippy enforces this.
- Add dependencies with `cargo add -p <crate> <name>` (never hand-edit
  versions) and say why the dependency is needed.
- If you made the same mistake twice, propose a lint, type or test that would
  have caught it.
