# 0004: A self-built updater with a signed manifest and a trial daemon

Status: accepted (2026-12-15)

## Context

oneiric ships two programs that must change together: `oneiricd`, which owns
running agents and a SQLite database, and the GPUI desktop app. An update
must not kill agent work at an arbitrary moment, must survive a failed
migration, and must be trustworthy before any Authenticode certificate
exists. Windows comes first; macOS later.

Ready-made options were weighed against that:

- **Velopack**: fast to adopt, with deltas and channels, but it force-stops
  every process running from the install root on apply, caps its hooks at
  15–30 s, needs the .NET SDK in CI, and verifies only hashes from the same
  unsigned feed. We would still write the daemon trial and rollback, and add
  our own manifest signature.
- **cargo-dist** (+ axoupdater): a good model for the CI side, but its
  updater serves shell and PowerShell installs of one binary, uses the
  GitHub API (rate-limited), and its GUI installer is MSI through WiX.
- **MSIX** (Store or App Installer): free signing and no SmartScreen, but
  package virtualization and OS-managed updates that stop processes fit
  badly with a long-lived daemon that spawns git and agents. It may become an
  extra channel later, not the main one.

Zed, Warp, VS Code and T3 Code all run their own update logic; T3 Code's
daemon protocol (durable pending update, snapshot, trial, commit or roll
back) is the closest to what oneiric needs.

## Decision

Build it ourselves, in `oneiric-update`:

- **First install** is a per-user Inno Setup installer (no admin) into
  `%LOCALAPPDATA%\Programs\oneiric\`. Each version lives side by side in
  `versions\<version>\`; `version.json` names the current and previous ones;
  `oneiric-launcher.exe` in the root starts the current version, so shortcuts
  never change and no running file is ever overwritten.
- **Releases** are GitHub Releases built by `.github/workflows/release.yml`.
  Each carries the update zip, the installer, `manifest-stable.json`, its
  `.minisig`, `SHA256SUMS` and build provenance attestations. Clients read
  `releases/latest/download/manifest-stable.json`, a redirect that is not
  rate-limited like the API.
- **Applying** runs out of process in `oneiric-updater` from the new version's
  directory: take the updater lock, record the pending update durably, wait
  for the old daemon's PID (passed in by the daemon) to exit, take the
  database lock, check free space, snapshot SQLite (`VACUUM INTO`), fence the
  database for this update, start the new `oneiricd --trial-dir`, which
  takes the database lock, migrates, binds, reports ready and holds at an
  activation gate (before its engine starts), then switch the pointer and
  release the gate. A failure before the snapshot is complete aborts with
  nothing changed and starts the old daemon again; any later failure kills
  the trial, restores the snapshot and starts the old version again.
- **Locks.** Every `oneiricd` holds an OS file lock on its database
  (`state.sqlite.lock`) for its whole life, and a second daemon on the same
  state exits at once. The updater snapshots and restores only while it
  holds that lock, so holding it is the proof that no daemon (old, trial or
  unrelated) uses the state; PIDs only say when to start trying, because
  they can be reused. `apply`, `recover`, staging and `activate` also take
  `updates\update.lock`, so only one of them runs per install root, and an
  update whose id is already in flight is refused until `recover` has run.
- **Fence.** While an update is between snapshot and commit or rollback,
  `state.sqlite.updating` names it, and only that update's trial may start
  on the state; any other daemon refuses until `recover` has finished the
  update. This closes the moment between the updater releasing the lock
  and the trial taking it, and keeps a daemon off a half-restored database.
- **Daemons inherit nothing.** The updater starts daemons with handle
  inheritance off (`CreateProcessW` through `winsafe`; the standard library
  always inherits every inheritable handle on Windows), and `oneiricd
  --log-file` writes its own log. Otherwise a caller that captured the
  updater's output through a pipe would wait for the daemon to exit.
- **Paths are absolute.** Daemons run with their version directory as the
  working directory, so the updater resolves `--state-dir`, `--root` and
  other paths against its caller's directory and the library refuses
  relative ones.
- **State lives outside the install root.** An installed `oneiricd` (one
  running from `versions\<v>\`) defaults to `%LOCALAPPDATA%\oneiric\state`
  (`~/Library/Application Support/oneiric/state` on macOS), so uninstalling
  keeps it. A development build defaults to `.dev`; `just dev` and `just
  daemon` pass `.dev/state`.

## Trust model

- The trust root is one **minisign** (Ed25519) public key, compiled in from
  `ONEIRIC_UPDATE_PUBLIC_KEY`. A build without it refuses to update. The
  secret key lives only in the `release` environment, which needs a
  reviewer's approval, and is used by the minisign CLI in a job that never
  runs repository code.
- The signed manifest pins every download by size and SHA-256 and carries
  the channel, version, `min_upgrade_from`, an expiry and a rollout
  fraction. A prerelease tag produces `manifest-prerelease.json`, never a
  stable manifest, and the stable channel refuses prerelease versions too.
  Releases are cut only from commits on `main`, and every third-party
  action in the release workflow is pinned to a commit SHA. Clients refuse
  bad signatures, other channels, prereleases on stable, downgrades,
  expired manifests (freeze attacks, or a stalled pipeline), installs older
  than `min_upgrade_from`, and files that do not match. Hashes are trusted
  only because the manifest that carries them is signed (the lesson of
  electron-updater's unsigned `latest.yml`).
- HTTPS (with the OS certificate store) hides what is fetched but is not
  what makes an update trustworthy.
- Build provenance attestations and immutable releases are for humans and
  auditors (`gh attestation verify`, `gh release verify`), not checked by the
  client.
- Authenticode signing is deferred; the release workflow has a placeholder
  that fails until it is implemented. Until then SmartScreen warns on first
  install. There is no key rotation protocol (TUF would provide one and was
  judged too heavy for now): a planned key change ships the new key in a
  release signed with the old one, and a lost or leaked key means users
  reinstall from a build that carries a new key.

## Rollback

- Before the trial starts the database is copied, fresh for every run. A
  snapshot is valid only while its update is pending: it is discarded once
  the update is rolled back or aborted, and a retry of the same update id
  takes a new one, so a rollback can never restore an older copy over work
  done since. (After a commit the snapshot stays until the next update as a
  manual backup; the updater never restores it.) There are no
  down-migrations: rollback restores the copy.
- The copy is written to a `.partial` file, flushed to disk, checked with
  `PRAGMA quick_check`, and only then renamed into place, so a crash or a
  failed `VACUUM INTO` never leaves a file that looks like a snapshot.
- Before snapshotting, the updater checks that the volume holding the
  snapshots and the one holding the database each have room for the
  database (main file plus WAL) and a 64 MiB margin, and aborts otherwise.
  Windows measures with `GetDiskFreeSpaceExW`; other platforms do not
  measure yet.
- A snapshot that fails, for any reason, aborts the update before anything
  changed; it never deletes the database. "There was no database" is
  recorded explicitly, and only then does a rollback remove the trial's new
  one.
- Restoring copies and flushes the snapshot next to the database first,
  and only then removes the WAL and shared-memory files and renames the
  copy into place, so a failed copy leaves the database as it was.
- The trial accepts no client until committed, so a rollback discards
  nothing a user did.
- The rollback is recorded as final in `pending.json` before the old
  daemon starts again. A rollback that cannot finish (the lock cannot be
  taken, or the restore fails) leaves the update pending and fenced for
  `recover`, and starts nothing.
- The previous version stays installed until the next update; `version.json`
  keeps it as `previous`, and the launcher falls back to it if the current
  version's app is missing.
- If the updater itself dies mid-update, `oneiric-updater recover` finishes
  the job from the durable record: a final phase is only moved to
  `last-update.json` (nothing is restored twice); if the gate had been
  released the update stands; otherwise it waits for the database lock
  (the trial exits on its own without a commit), then rolls back. If the
  lock stays taken it refuses rather than restore under a live daemon.

## The installer

The installer copies the new version into its own directory and then runs
`oneiric-updater activate`, which only switches the pointer. It refuses
(before copying, through `oneiric-updater preinstall`, and again while
switching) to install a version older than the current one, while an update
is in flight, and while the installed daemon holds its database lock, so the
pointer never changes under a running daemon. The remaining gap: this path
takes no snapshot and runs no trial, so the new daemon migrates the state on
its first start without a way back. Routing the installer through `apply`
is a later item.

## Consequences

- We own roughly three thousand lines of update code and its tests; the
  state machine is tested with an injected process, clock and disk-space
  boundary against real SQLite files and real locks, and integration tests
  run the real daemon and updater binaries in a temporary install root.
- Two small dependencies carry the Windows-only parts that safe Rust cannot
  reach (unsafe code is forbidden in the workspace): `winsafe` (process
  creation without handle inheritance, free disk space). File locks use
  the standard library's `File::try_lock`.
- `oneiric-install` holds what the daemon shares with the updater (trial
  handshake files, atomic writes, the per-user state directory), so the
  daemon does not link the updater's network and archive code.
- No deltas: an update downloads the whole zip (tens of MB).
- The daemon will decide when to update (quiescing turns first) and spawn
  the updater; the protocol events and the UI banner are a later slice.
- Static hosting means staged rollouts happen client-side, by hashing a
  random per-install id with the version.
