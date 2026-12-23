# 0030: The daemon updates itself through the installed updater, and only on the user's click

Status: accepted (2026-12-23)

## Context

ADR 0004 built everything an update needs (a signed manifest, staging, a
trial daemon, rollback, `recover`) and left out who decides when. Nothing
called `oneiric-updater`, so an update meant running it by hand.

Zed is the model for what the user sees: it checks when it starts and every
hour, downloads in the background, and then shows a small dot on the user
menu's button, whose menu starts with "Restart to Update". Zed updates one
program. Here two change together, and one of them, the daemon, runs agents
that a restart interrupts.

## Decision

- **The daemon decides, the updater does.** `oneiricd` runs the
  `oneiric-updater` of its own version as a process
  (`oneiric_server::updates`), so it still links no network, archive or
  signature code, and every check stays where ADR 0004 put it. What it runs
  and what it is told are types in `oneiric_install::updater`: `status`,
  `check` and `stage` take `--json` and print one line; prose is for people.
- **When.** Ten seconds after it starts and every hour after that, while
  `updates.auto` is on (the default, machine scope). Off, only when a client
  asks (`check_for_updates`, "Check now"), which also downloads. A version
  already staged from the archive the signed manifest names (`staged.json`
  holds its SHA-256) is not downloaded again, and one download runs at a time
  per install root (`updates\download.lock`).
- **Who.** Only a daemon that runs from a version directory of an install
  root and was built with the update key. A development build says it is one.
  A daemon whose install already points at another version (a second daemon on
  the same root updated it) says that and stops checking. Its version is its
  directory's name, which is what the pointer and the releases are compared
  with.
- **State, not events.** How the daemon stands with a newer version
  (`WireUpdate`: unavailable and why, unchecked, checking, up to date and as
  of when, downloading, ready, installing, a failed check, a failed install)
  is observed, like the plan usage: sent to clients that `watch_updates`,
  replaced whole, never in the log.
- **What stays said.** A version that is ready stays ready when a later check
  fails; only a check that finds no newer release takes it back. A version
  that was tried and rolled back is not offered again until the user asks for
  a check, or a newer one is out: `last-update.json` says so after a restart
  too.
- **Only a click installs.** `install_update` moves ready to installing in
  one step, so a second click, or a second client, starts nothing more. With
  `ask`, which the app always sends first, the daemon counts the threads that
  a restart would interrupt (a turn, also one waiting for an approval or a
  usage limit; a git action; a worktree being made; a background task; a
  terminal that runs something) and, if there are any, does nothing and
  replies with how many. The app then asks, and sends it again without `ask`.
  What is interrupted is handled as for any stop of the daemon (ADR 0009): the
  turn says so and offers a retry.
- **The hand-over.** The daemon starts the *staged* version's updater
  (`apply`), with its own PID, state, config and the address it really
  listens on. That process inherits nothing and leaves the daemon's job, so it
  shares no pipe with it; it answers in a file (`apply --report`):
  `recorded` once `pending.json` is durable, or `refused` and why. The daemon
  exits only after `recorded`. This closes the gap ADR 0004 noted: an `apply`
  that fails before it has a record leaves the daemon running, the version
  ready again, and the user told why. An updater that says nothing within a
  minute is killed, and `recover` ends whatever it left.
- **Nothing holds it up.** From the click on, commands that start work are
  refused, so nothing begins that would be cut off without a word. The daemon
  gives blocking work (a commit hook, a push, a fetch) five seconds after the
  engine has stopped and then exits, and the updater waits ten minutes for a
  daemon it has told: giving up earlier would leave none running.
- **After a crash.** A daemon that finds its state fenced runs `recover`
  before it takes the state, instead of only telling the user to. If the
  update had gone through, it starts the new version's daemon the same way it
  was started itself and exits. A pending update that never got as far as the
  fence is recovered once the daemon runs; while another updater is at work
  it waits.
- **The app follows.** It keeps its window open while the daemon is away and
  says the update is under way. When its connection changes it reads the
  install's version pointer; once that names another version than its own, it
  has the launcher start the app with the same arguments and quits. It reads
  the pointer rather than asking the new daemon, because an old app may not be
  able to talk to it (a new `PROTOCOL_VERSION`). After a rollback the pointer
  is unchanged, so the window stays, the old daemon answers, and a notice says
  why. Every window that was open does this, whichever asked.
- **What was not sent goes along.** Just before it starts the new version, a
  window writes what the user wrote and has not sent to a file of its own,
  `unsent-<pid>.json` in the app's local config directory: every composer's
  words, attachments and choices, the commit message, comments on pull
  requests, and which thread was shown. A window that opens takes the oldest
  such file no other window has locked, puts it back once the daemon has sent
  its threads, and only then deletes it. If it cannot be written, or the new version cannot be started,
  the old window stays and asks the user to restart by hand; it then writes
  the file as it closes. Any other close keeps nothing, as before. The file
  crosses versions, so its parts may only be added to.
- **A failed check never nags.** It is on the settings' General page only.
  The main window shows an update that is ready (the dot, the menu item) and
  what became of one the user started.

## Considered options

- **The app checks and downloads, as Zed does.** Rejected: behaviour belongs
  in the daemon (ADR 0001), two windows would do it twice, and the phone app
  could not.
- **`oneiric-server` depending on `oneiric-update`.** Rejected: the daemon
  would link TLS, zip and signature code, and an update bug could take the
  daemon down with it.
- **A pipe to the updater for the hand-over.** Rejected: the daemon exits
  while the updater runs, and a write to a closed pipe must never decide an
  update. `Spawn::daemon` lets nothing be inherited, on purpose.
- **Closing the app at once and starting it again when the update ends.**
  Rejected: something else would have to wait for the end, and a failed
  update would leave the user without a window that says so.
- **The daemon keeps what is not sent.** Rejected for now: it is about one
  window on one device, and the daemon is away just when it would be written.
- **Waiting for agents to finish before updating.** Left for later: turns can
  wait hours for a usage limit, and the user can click when they are done.

## Consequences

- The contract between a daemon and the *next* version's updater
  (`ApplyLaunch`, `ApplyReport`) crosses versions: it may only gain optional
  parts.
- The end-to-end tests (`oneiric-server`'s `tests/it/self_update.rs`) run the
  real `oneiricd` and updater in a temporary install root against a local
  release signed with the test key. The shipped updater trusts one key and
  HTTPS only, so the tests build their own from the same command line
  (`examples/test-updater.rs`), which says where releases come from
  (`oneiric_update::cli::Releases`).
- If the updater dies after the daemon has exited, nothing starts a daemon by
  itself; the next start recovers. The app does not start the daemon yet.
- An image pasted but not yet saved by the daemon, and what is typed at a
  terminal's prompt, are still lost when the app starts itself again.
- Not yet proved, since no release exists: a download from GitHub, and the
  installed app starting itself again through the launcher.
