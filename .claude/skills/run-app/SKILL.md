---
name: run-app
description: Runs the oneiric desktop app and daemon and drives the live window (screenshots, clicks, typing) through its dev-only MCP server, or renders single GPUI components with the gallery. Use after changing anything in oneiric-ui, the desktop app, or behaviour a user would see.
---

# Seeing a change in the running app

Tests come first; this skill is for what tests cannot show. Read every
screenshot you take and say what you see; a UI change is unverified until you
have looked at it.

## A UI component (gallery)

1. `just gallery <component>`. Components are listed in
   `crates/oneiric-ui/src/bin/gallery.rs` (`thread-list`, `composer-typed`,
   `composer-rejected`, ...). It opens a real window, captures it, writes
   `.dev/shots/<component>.png` and exits.
2. Read the PNG and compare it with what the change should produce.
3. New component or state? Add a fixture to the gallery (data from
   `view_model` fixtures, never from a live daemon).

## The live app (automation MCP server)

`just dev` builds the daemon and the app with the `automation` feature, runs
`oneiricd` against `.dev/state` and opens the window. While the app runs (and
only then) it serves MCP at `http://127.0.0.1:7879/mcp`; `.mcp.json` registers
it as `oneiric-desktop`.

1. Start it in the background: `just dev`, or for a throwaway state run the
   built binaries yourself and record both PIDs:
   `target/debug/oneiricd.exe --state-dir .dev/<name> & echo $!` then
   `target/debug/oneiric.exe & echo $!`. The app prints
   `automation: MCP server at ...` when ready.
2. Drive it with the tools: `state` and `list_elements` to see what is there
   (selectors, roles, bounds), `click {selector}`, `type_text {text}` (click an
   input first), `press_keys {keys}` (`enter`, `ctrl-a backspace`), then
   `state` and `screenshot {name}` to check the result. Screenshots land in
   `.dev/shots/<name>.png`. Daemon replies are asynchronous: wait a moment
   before reading `state` after a submit.
3. No MCP client in your session (the server appeared after it started)?
   POST JSON-RPC with curl; the server is stateless, so each call stands alone:
   ```sh
   curl -s http://127.0.0.1:7879/mcp -H 'Content-Type: application/json' \
     -H 'Accept: application/json, text/event-stream' \
     --data '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"screenshot","arguments":{"name":"after-click"}}}'
   ```
4. Done when every screenshot you took is read and described, and the
   processes you started are stopped by the PIDs you recorded (or the `just
   dev` window is closed, which also stops its daemon).

## Rules

- State lives in `.dev/`; dev runs never touch real user data.
- Stop only processes you started, by the PID you captured; never by name.
- Windows locks running executables: stop the app before rebuilding.
- The automation server is for dev builds only; it binds 127.0.0.1 and
  refuses requests with an `Origin` header or a non-loopback `Host`.
