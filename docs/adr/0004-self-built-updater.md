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
  database lock, fence the database for this update, check free space,
  snapshot SQLite (`VACUUM INTO`), start the new `oneiricd --trial-dir
  --update-id`, which takes the database lock, migrates, proves the state
  still takes an append (a probe insert into the event log, rolled back),
  loads the whole event log into its engine, binds, reports ready and
  holds at an activation gate (serving no one), then switch the pointer
  and release the gate. The trial has 60 s plus 1 s per MiB of the
  database to report ready, because replay grows with the log
  (`--ready-timeout-secs` overrides it). A failure before the snapshot is
  complete aborts with nothing changed and starts the old daemon again;
  any later failure kills the trial, restores the snapshot and starts the
  old version again.
- **Locks.** Every `oneiricd` holds an OS file lock on its database
  (`state.sqlite.lock`) for its whole life, and a second daemon on the same
  state exits at once. The updater snapshots and restores only while it
  holds that lock, so holding it is the proof that no daemon (old, trial or
  unrelated) uses the state; PIDs only say when to start trying, because
  they can be reused. `apply`, `recover`, staging and `activate` also take
  `updates\update.lock`, so only one of them runs per install root, and
  read the version pointer only while they hold it. An update whose id is
  already in flight is refused until `recover` has run.
- **Runs are single-use.** Each run of an update records a random token;
  the commit file the updater writes holds it, and `recover` trusts a
  commit only from this run, in the trial phase. `apply` clears the
  update's trial directory before it records anything, and refuses the id
  of the last committed update (its trial directory and backup snapshot
  belong to that update). Only the last one is checked: an older committed
  id may be used again, because the next commit pruned what it left and
  the run token means nothing an earlier run left is trusted.
- **Fence.** `state.sqlite.updating` marks an update that is between
  taking the database lock (before its snapshot) and its final phase. It
  is a JSON record of the update id, the run token and the install root
  that set it, written to a temporary file, flushed and renamed into place
  (an empty or unreadable one names no update, but still fences). Only
  that update's trial (`--update-id` must match) may start on the state; a
  normal daemon checks the fence before it takes the lock and again after,
  and refuses. The fence goes up before a snapshot is recorded, so a
  rollback restores a snapshot only over a state fenced for its run:
  without that fence another daemon may have run, and the database is kept
  instead (the update is recorded as abandoned). Both `apply`'s rollback
  and `recover` check this again after they have the database lock, since
  the fence can disappear while they wait for it. The fence comes down
  only after the final phase is recorded; if it cannot be lifted the
  update stays pending (nothing reports success or starts a daemon that
  would exit at once).
- **Whose fence.** A fence is this run's if its token matches; an
  update's still in flight if the install root that set it has that run
  pending (an update records itself as pending before it fences and lifts
  its fence before it clears the record, so the record decides exactly);
  otherwise nobody's. Two install roots can share the per-user state, so
  this matters: an update lifts only its own run's fence, nothing ever
  writes a fence over another one, and a fence nobody owns is lifted only
  under the database lock, by `apply` (before it fences), `recover` and
  `activate`. A pending update's fence is left alone by every other root:
  `apply` aborts, `recover`, `activate` and `preinstall` refuse (exit 6)
  naming the root that can finish it. Uninstalling does not delete the
  fence (it might be another install's); with the records gone, this
  install's own is nobody's and the next `activate` or `recover` lifts
  it. A trial waits up to 15 s for the lock, because a normal daemon
  started in the gap may hold it for a moment before it sees the fence.
- **Daemons inherit nothing.** The updater starts daemons with handle
  inheritance off (`CreateProcessW` through `winsafe`; the standard library
  always inherits every inheritable handle on Windows), and `oneiricd
  --log-file` writes its own log. Otherwise a caller that captured the
  updater's output through a pipe would wait for the daemon to exit.
- **Daemons leave the caller's job.** They are also started with
  `CREATE_BREAKAWAY_FROM_JOB`, so a job object the updater runs in (a
  terminal's, an IDE task runner's, CI's, later the daemon's or the app's)
  that kills its processes on close does not take the committed daemon
  with it. A job that does not allow breakaway makes `CreateProcessW` fail
  with access denied; the daemon is then started inside the job rather
  than not at all, and the updater warns on stderr that it stays there.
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
- Before snapshotting, the updater checks there is room for the snapshot
  and, should it roll back, the restore's staging copy next to the
  database, each as large as the database (main file plus WAL), plus a
  64 MiB margin for the trial's growth. On one volume that is twice the
  database plus the margin; on two, each volume needs one copy plus the
  margin. Windows measures with `GetDiskFreeSpaceExW` and tells volumes
  apart with `GetVolumePathNameW`; other platforms do not measure yet.
- A snapshot that fails, for any reason, aborts the update before anything
  changed; it never deletes the database. "There was no database" is
  recorded explicitly, and only then does a rollback remove the trial's new
  one.
- Restoring copies and flushes the snapshot next to the database first,
  and only then removes the WAL and shared-memory files and renames the
  copy into place, so a failed copy leaves the database as it was.
- The trial accepts no client until committed, so a rollback discards
  nothing a user did. It reports ready only after a probe append (rolled
  back) succeeded and its engine has replayed the whole log, so a version
  that cannot write to the log or read it is rolled back rather than
  committed.
- The rollback is recorded as final in `pending.json` before the old
  daemon starts again. A rollback that cannot finish (the lock cannot be
  taken, the version pointer or the database cannot be restored) leaves
  the update pending and fenced for `recover`, and starts nothing.
- The previous version stays installed until the next update; `version.json`
  keeps it as `previous`, and the launcher falls back to it if the current
  version's app is missing. Pruning (after `activate` or a commit) removes
  only versions older than the current one, other than the previous one
  and any the pending update names: a newer version was staged for an
  update not applied yet and is kept. Without a pointer, or with a pending
  record it cannot read, it removes nothing.
- If the updater itself dies mid-update, `oneiric-updater recover` finishes
  the job from the durable record: a final phase is only moved to
  `last-update.json` (nothing is restored twice); if this run's commit was
  written the update stands; if the state is not fenced for the run the
  database is kept; otherwise it waits for the database lock (the trial
  exits on its own without a commit), checks the fence again, then rolls
  back. By default it waits as long as a trial can live on that database
  (15 s for its lock, the ready allowance above, 120 s at the activation
  gate) plus a minute, and at least 15 minutes, so a trial still within
  its deadline is never reported as a busy state. If the lock stays taken it refuses rather
  than restore under a live daemon. A fence torn by a crash is lifted in
  the same run.
- If the snapshot is gone (deleted by hand, say), a rollback can never
  finish. `oneiric-updater recover --abandon` gives the update up on
  purpose, under both locks: the database is kept as it is, the previous
  version is made current again, the fence is lifted, and `last-update.json`
  records it as abandoned. If the database was already migrated, the
  previous version refuses it, and installing the newer version again is
  the way forward.

## The installer

The installer copies the new version into its own directory and then runs
`oneiric-updater activate`, which only switches the pointer. It refuses
(before copying, through `oneiric-updater preinstall`, and again while
switching) to install a version older than the current one, while an update
is in flight (in this install, or in another one whose fence is on the
state), and while the installed daemon holds its database lock, so the
pointer never changes under a running daemon. `activate` also lifts a
fence no update owns. The remaining gap: this path
takes no snapshot and runs no trial, so the new daemon migrates the state on
its first start without a way back. Routing the installer through `apply`
is a later item.

## Consequences

- We own roughly three thousand lines of update code and its tests; the
  state machine is tested with an injected process, clock and disk-space
  boundary against real SQLite files and real locks, and integration tests
  run the real daemon and updater binaries in a temporary install root.
- Small dependencies carry the Windows-only parts that safe Rust cannot
  reach (unsafe code is forbidden in the workspace): `winsafe` (process
  creation without handle inheritance and out of the caller's job, free
  disk space and volumes), and, in tests only, `win32job` (job objects, to
  check that breakaway). File
  locks use the standard library's `File::try_lock`; on Windows the
  database's lock file is opened without delete sharing, so it cannot be
  deleted while held (Unix cannot prevent that unlink; a known gap until
  macOS ships).
- Known gap, for later: when `apply` fails before it has recorded the
  update, no daemon is restarted, so the daemon-driven flow must exit only
  after the updater confirms `pending.json` is written.
- `oneiric-install` holds what the daemon shares with the updater (trial
  handshake files, atomic writes, the per-user state directory), so the
  daemon does not link the updater's network and archive code.
- No deltas: an update downloads the whole zip (tens of MB).
- The daemon will decide when to update (quiescing turns first) and spawn
  the updater; the protocol events and the UI banner are a later slice.
- Static hosting means staged rollouts happen client-side, by hashing a
  random per-install id with the version.
