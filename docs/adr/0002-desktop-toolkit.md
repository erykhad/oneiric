# 0002: GPUI for the desktop app on Windows and macOS

Status: accepted (2026-12-15)

## Context

The desktop UI must be native. The options weighed were GPUI (Zed's Rust
framework, with gpui-component 1.0), WPF or WinUI 3 on Windows with SwiftUI or
AppKit on macOS, and Iced. Published Windows numbers put small GPUI apps at
roughly 19–25 MB private working set at idle, WinUI 3 at 24–74 MB and WPF near
17 MB; none compare the toolkits directly.

## Decision

Use GPUI 0.3 with gpui-component 1.0, pinned exactly, in `oneiric-ui` and the
`oneiric` binary only. One Rust codebase serves Windows first, then macOS.

No comparative prototype against WPF or WinUI 3 will be built. The choice rests
on the idle-memory evidence above, keeping the whole desktop in Rust, and one
UI codebase for both desktops.

## Known gaps and mitigations

- Windows glyph uploads inflate memory with many distinct glyphs
  (zed-industries/gpui#110, open). Measure on target GPUs; carry the fix if needed.
- Dense, non-virtualized layouts are slow; long lists are always virtualized.
- No terminal widget; one will be built on `alacritty_terminal`, as Zed does.
- No headless renderer on Windows, but `Window::render_to_image` works on a real
  window behind GPUI's `test-support` feature. The gallery uses it to capture
  components (verified on Windows 11 when this repository was scaffolded).
- Little public GPUI code for agents to learn from; pin versions and read the
  crate source in `~/.cargo/registry` instead of guessing APIs.

## Consequences

- GPUI's weak spots are handled in GPUI rather than by switching: the gaps
  above are worked around, patched, or reported upstream as they are hit.
- Performance is watched in the app itself. Once the transcript and terminal
  exist, record idle private bytes, memory after long streaming, frame time
  while streaming and cold start, and treat regressions as bugs.
- GPUI stays confined to `oneiric-ui` and `oneiric` (enforced by `cargo deny`),
  so the daemon and protocol never depend on this decision.
