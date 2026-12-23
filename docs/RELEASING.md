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
or while an update is in progress (in this install, or in another one on
the same state). `activate` checks the same again while it switches
`version.json`, and lifts an update fence no update owns any more. What the
updater prints is written to the setup log (always on), and a refusal shows
its reason. It takes no snapshot and runs no trial: the new
daemon migrates the state on its first start, with no way back (see ADR
0004). In-place updates (`oneiric-updater apply`) do both.

The app icon is `assets/brand/oneiric.ico`, generated from
`assets/brand/app-icon.svg` (`cargo run -p oneiric-automation --bin
brand-icon`; a test fails while the two disagree). The build scripts of
`oneiric` and `oneiric-update` compile it into `oneiric.exe` (Explorer, and
GPUI's window icon) and `oneiric-launcher.exe` (the Start-menu shortcut and
the uninstall entry), and the installer uses it for `setup.exe`.

Uninstalling removes the programs and update records but keeps user data
(`%LOCALAPPDATA%\oneiric\state`), including an update fence on it, which may
belong to another install; one this install set is owned by no update once
the records are gone, and the next setup (`activate`) or `recover` lifts it.
Uninstalling refuses (rather than stopping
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
was committed, rolling it back otherwise, or keeping the database if the
fence went away meanwhile, since another daemon may have used it), or, if
no update is pending, lifts a fence that no update owns any more. A fence
names the install that set it; if that install still has the update
pending, `recover` refuses and names it: run `recover --root <that
install>` instead. Quit oneiric first: `recover` works only while no daemon
holds the state. `--state-dir DIR` names another state directory; the
default is the installed daemon's.

If `recover` keeps failing because the update's snapshot is gone,
`oneiric-updater recover --abandon` gives the update up and keeps the
database as it is; the previous version is made current again. If the new
version had already migrated the database, the previous version refuses it;
install the newer version again.

Last resort, only while no oneiric program runs: delete
`state.sqlite.updating` from the state directory by hand. This skips any
rollback the pending update still needed: its `recover` then keeps the
database as it is and records the update as abandoned.

An installed `oneiricd` runs `recover` itself when it finds its state fenced
(ADR 0030), so this is needed only where it says that failed.

## How an installed oneiric updates

An installed daemon checks ten seconds after it starts and every hour, while
`updates.auto` is on, and stages what it finds; the app then offers "Restart
to update". Settings → General shows how that stands and has "Check now". The
daemon runs its version's `oneiric-updater` for all of it (ADR 0030); the same
steps by hand, from the installed version's folder:

```
oneiric-updater status
oneiric-updater check
oneiric-updater stage
```

`--json` makes each answer with one line of JSON, as the daemon reads it. A
build without `ONEIRIC_UPDATE_PUBLIC_KEY` says on the General page that it
cannot update itself. To see a whole update without a release, run
`just test -p oneiric-server self_update`: the real daemon and updater, a
release signed with the test key, and a server on this machine.

After the first release, check once by hand what those tests cannot: that an
older installed version finds it on GitHub, and that the app comes back in the
new version.

## Updater exit codes

`oneiric-updater help` lists them too.

| Code | Meaning |
| --- | --- |
| 0 | ok |
| 1 | error (a bad command line too) |
| 2 | `apply`: the update was rolled back; the previous version is current again |
| 3 | `apply`: the update was aborted; nothing was changed |
| 4 | refused: older than the installed version |
| 5 | refused: oneiric is running |
| 6 | refused: an update is in progress (in this install, or in another one on the same state), or another updater runs |
| 7 | `apply`, `recover`: the update is recorded as committed (the new version runs) or rolled back, but its fence could not be lifted; it stays pending: run `recover` |
| 8 | `apply`: the update was abandoned: its fence was gone when the rollback had the database, so the database was kept as it was; the previous version is current again |

Setup runs only `preinstall` and `activate`, which exit 0, 1, 4, 5 or 6.

## How long a trial has

`apply` gives the new daemon 60 s plus 1 s per MiB of the database (main
file and WAL) to report ready, since it replays the whole event log first;
`--ready-timeout-secs` overrides that. A trial that reported ready waits
120 s for its commit, then exits. `recover` waits for a trial still running
to give up for as long as one can live on that database (15 s for its
lock, the same ready allowance, 120 s for its commit) plus 60 s, and at
least 15 minutes; `--trial-timeout-secs` overrides that. If the state is
still in use after that, `recover` refuses rather than restore under a
live daemon. An `apply` given a `--ready-timeout-secs` longer than the
default may need the same longer wait passed to `recover`.

## Known gaps

- Free disk space is measured before a snapshot on Windows only; macOS and
  Linux builds skip the check until they get an implementation.
- The installer's path has no snapshot or trial (above).
- On macOS and Linux a held `state.sqlite.lock` can still be deleted by
  hand, which would let a second daemon start; Windows refuses the delete.
- If the updater dies after the daemon has exited for it, nothing starts a
  daemon by itself; the next `oneiricd` that is started recovers first.
