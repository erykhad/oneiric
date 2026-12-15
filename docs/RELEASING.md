# Releasing

How oneiric releases are built, signed and published, and the setup that has
to be done by hand once. Design and trust model:
`docs/adr/0004-self-built-updater.md`.

## One-time setup

Do these yourself; nothing in the repository can do them for you.

### 1. Generate the minisign keypair

Install minisign 0.11 or 0.12 (a release from
https://github.com/jedisct1/minisign/releases, or your package manager).
Generate an **Ed25519** key with a strong password, on a machine you trust:

```
minisign -G -p oneiric-update.pub -s oneiric-update.key
```

If your minisign is 2.x, which defaults to post-quantum SLH-DSA keys, ask it
for an Ed25519 key instead: the release job signs with Ubuntu's minisign
0.11, which only knows Ed25519. (The client accepts both.)

- `oneiric-update.pub` has two lines; the second (starting `RW`) is the
  public key. It is not secret.
- `oneiric-update.key` is the secret key, encrypted with your password.
  Keep an offline backup of the file and the password (a password manager
  plus an encrypted backup). Losing it means existing installs can no longer
  be updated; they have to reinstall.

Never use `crates/oneiric-update/test-fixtures/test-update-key.*`: that pair
is public and exists only for tests.

### 2. Create the `release` environment

GitHub → Settings → Environments → New environment `release`:

- **Required reviewers**: add yourself (and any co-maintainer). Every
  release then waits for an approval before the signing job can read the
  secrets.
- **Deployment branches and tags**: "Selected branches and tags", add the
  tag rule `v*`.
- **Environment secrets**:
  - `MINISIGN_SECRET_KEY`: the full contents of `oneiric-update.key`
    (both lines).
  - `MINISIGN_PASSWORD`: its password.

### 3. Add the public key to the build

Settings → Secrets and variables → Actions → **Variables** (repository
level, not secret):

- `ONEIRIC_UPDATE_PUBLIC_KEY`: the `RW...` line from `oneiric-update.pub`.
  The release build compiles it in; a build without it refuses to update,
  and the workflow fails early if it is missing. To try updates from a local
  build, set the same variable in your shell before `cargo build`.
- `ONEIRIC_MIN_UPGRADE_FROM` (optional, default `0.0.0`): the oldest version
  allowed to update to the next release. Raise it when an upgrade path is
  dropped; older installs are told to reinstall.

### 4. Protect tags and releases

- Settings → General → Releases: turn on **immutable releases**, so a
  published release's tag and assets can never change. The workflow uploads
  everything to a draft first and publishes last, as immutability requires.
- Settings → Rules → Rulesets: add a tag ruleset for `v*` that restricts
  creation, update and deletion to maintainers.

### Later: code signing

Executables and the installer are not Authenticode-signed yet, so
SmartScreen warns on first install. The workflow's `sign executables
(deferred)` step runs only once a `CODE_SIGNING_CONFIGURED` secret exists,
and fails until real signing replaces it (see the research notes and
ADR 0004 for the options).

## Cutting a release

1. Make sure `main` is green.
2. Set the version: edit `version` under `[workspace.package]` in the root
   `Cargo.toml` (it is the one version for every crate), run `cargo check` to
   refresh `Cargo.lock`, and commit (`Release 0.2.0`) through a pull
   request.
3. Once the pull request is merged, tag **the merge commit on `main`** (not
   the branch's last commit) and push the tag:
   ```
   git fetch origin main
   git tag -s v0.2.0 -m "oneiric 0.2.0" origin/main
   git push origin v0.2.0
   ```
   The workflow's first step fails unless the tagged commit is on `main`.
   A tag with a hyphen (`v0.3.0-rc.1`) becomes a prerelease: its manifest
   is `manifest-prerelease.json`, never `manifest-stable.json`, the release
   is never "latest", and the client's stable channel refuses prerelease
   versions anyway, so no client is offered it.
4. The `release` workflow runs `just check`, builds, packages and attests,
   then waits for your approval on the `release` environment. Approve it.
5. The publish job signs the manifest (`manifest-stable.json`), verifies the signature
   against `ONEIRIC_UPDATE_PUBLIC_KEY`, writes `SHA256SUMS`, creates a draft
   release with every asset and publishes it. From then on, clients reading
   `https://github.com/erykhad/oneiric/releases/latest/download/manifest-stable.json`
   see it.

The manifest expires 90 days after the release. If no release ships in that
time, clients stop updating and report an expired manifest; cut a release
(a patch release is fine) before then.

To check a release by hand:

```
gh release download v0.2.0 -p "manifest-stable.json*"
minisign -V -P <RW... public key> -m manifest-stable.json
gh attestation verify oneiric-0.2.0-windows-x86_64.zip -R erykhad/oneiric
```

## Building the installer locally

Install Inno Setup 6 (https://jrsoftware.org/isdl.php; GitHub's
`windows-latest` image already has it), then:

```
just installer
```

That builds release binaries and writes `target/dist/` with the update zip
and `oneiric-<version>-windows-x86_64-setup.exe`. If `ISCC.exe` is not on
`PATH` or in the default `Inno Setup 6` folder, set `$env:ISCC` to it.

The installer is per-user: it installs to
`%LOCALAPPDATA%\Programs\oneiric`, adds a Start-menu shortcut to the
launcher and runs `oneiric-updater activate`. Before copying anything it
runs the new version's `oneiric-updater preinstall`, and it refuses to
install a version older than the installed one, while oneiric's daemon is
running (it holds the lock on `%LOCALAPPDATA%\oneiric\state\state.sqlite`),
or while an update is in progress. `activate` checks the same again while it
switches `version.json`, and lifts an update fence no update owns. What the
updater prints is written to the setup log (always on), and a refusal shows
its reason. It takes no snapshot and runs no trial: the new
daemon migrates the state on its first start, with no way back (see ADR
0004). In-place updates (`oneiric-updater apply`) do both.

Uninstalling removes the programs and update records (and an update fence
left on the state, which nothing could lift without those records) but
keeps user data (`%LOCALAPPDATA%\oneiric\state`), and refuses (rather than stopping
anything) while a program file is in use, naming the file: oneiric may still
be running, or a scanner may have the file open for a moment.

## Where state lives

An installed `oneiricd` keeps its state in `%LOCALAPPDATA%\oneiric\state`
(`~/Library/Application Support/oneiric/state` on macOS). A development
build defaults to `.dev` relative to its working directory; `just dev` and
`just daemon` pass `.dev/state`. Never point a development build at the
installed state directory.

## When the daemon will not start after an update

`oneiricd` refuses to start while `state.sqlite.updating` exists next to its
database (the update fence), saying which update set it. Run, from the
installed version's folder (`%LOCALAPPDATA%\Programs\oneiric\versions\<v>\`):

```
oneiric-updater recover
```

It finishes an update an earlier updater left in flight (keeping it if it
was committed, rolling it back otherwise), or, if no update is pending,
lifts a fence that no update owns any more. Quit oneiric first: `recover`
works only while no daemon holds the state. `--state-dir DIR` names another
state directory; the default is the installed daemon's.

If `recover` keeps failing because the update's snapshot is gone,
`oneiric-updater recover --abandon` gives the update up and keeps the
database as it is; the previous version is made current again. If the new
version had already migrated the database, the previous version refuses it;
install the newer version again.

Last resort, only while no oneiric program runs: delete
`state.sqlite.updating` from the state directory by hand. This skips any
rollback the pending update still needed.

## Known gaps

- Free disk space is measured before a snapshot on Windows only; macOS and
  Linux builds skip the check until they get an implementation.
- The installer's path has no snapshot or trial (above).
- On macOS and Linux a held `state.sqlite.lock` can still be deleted by
  hand, which would let a second daemon start; Windows refuses the delete.
- Daemons are started without `CREATE_BREAKAWAY_FROM_JOB`, so one the
  updater restarts can die with its caller's job object.
- If `apply` fails before it has recorded the update, it restarts no
  daemon; the daemon-driven flow (a later slice) must exit only after the
  updater confirms `pending.json` is written.
- Pruning after `activate` or a commit can delete a version that was
  staged but not yet applied.
