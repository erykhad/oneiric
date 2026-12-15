---
name: run-app
description: Runs the oneiric UI and daemon to verify a change visually and end to end, capturing screenshots of GPUI components on Windows. Use after changing anything in oneiric-ui, the desktop app, or behaviour a user would see.
---

# Seeing a change in the running app

Tests come first; this skill is for what tests cannot show.

## A UI component (preferred)

1. `just gallery <component>` (components: `thread-list`,
   `thread-list-empty`, `thread-list-long`). It opens a real window, captures
   it with GPUI's `render_to_image`, writes `.dev/shots/<component>.png` and
   exits. The first build with the `capture` feature takes a few minutes.
2. Read the PNG and describe what you see. Compare it with what the change
   should produce. Do not claim a UI change works without looking.
3. New component? Add a fixture to `crates/oneiric-ui/src/bin/gallery.rs`
   (data from `view_model` fixtures, never from a live daemon).

## Daemon and desktop app together

1. `just dev` builds both, starts `oneiricd` against `.dev/state` and opens the
   desktop window; closing the window stops the daemon.
2. Daemon logs go to the terminal. Use `RUST_LOG=debug` for more.
3. Windows locks running executables: close the app before rebuilding.

## Rules

- Never point a dev run at real user data; state lives in `.dev/`.
- Kill only processes you started, by the PID you captured. Never kill by name.
- Capturing the full desktop window is not wired up yet; use the gallery.
