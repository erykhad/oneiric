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
  directory: record the pending update durably, wait for the old daemon's PID
  (passed in by the daemon) to exit, snapshot SQLite once per update
  (`VACUUM INTO`), start the new `oneiricd --trial-dir`, which migrates,
  binds, reports ready and holds at an activation gate, then switch the
  pointer and release the gate. Any failure kills the trial, restores the
  snapshot and starts the old version again.

## Trust model

- The trust root is one **minisign** (Ed25519) public key, compiled in from
  `ONEIRIC_UPDATE_PUBLIC_KEY`. A build without it refuses to update. The
  secret key lives only in the `release` environment, which needs a
  reviewer's approval, and is used by the minisign CLI in a job that never
  runs repository code.
- The signed manifest pins every download by size and SHA-256 and carries
  the channel, version, `min_upgrade_from`, an expiry and a rollout
  fraction. Clients refuse bad signatures, other channels, downgrades,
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

- Before the trial starts the database is copied once per update id and
  never overwritten, so a retry cannot replace the good copy with a failed
  trial's state. There are no down-migrations: rollback restores the copy.
- The trial accepts no client until committed, so a rollback discards
  nothing a user did.
- The previous version stays installed until the next update; `version.json`
  keeps it as `previous`, and the launcher falls back to it if the current
  version's app is missing.
- If the updater itself dies mid-update, `oneiric-updater recover` finishes
  the job from the durable record: it waits for the trial to give up (it
  exits on its own without a commit), then rolls back, or keeps the update
  if the gate had been released.

## Consequences

- We own roughly two thousand lines of update code and its tests; the state
  machine is tested with an injected process and clock boundary, and an
  integration test runs the real daemon binaries in a temporary install root.
- No deltas: an update downloads the whole zip (tens of MB).
- The daemon will decide when to update (quiescing turns first) and spawn
  the updater; the protocol events and the UI banner are a later slice.
- Static hosting means staged rollouts happen client-side, by hashing a
  random per-install id with the version.
