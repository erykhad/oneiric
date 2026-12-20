# 0018: A changed file's diff is a query the daemon answers with parsed hunks

Status: accepted (2026-12-20)

## Context

The design canvas's GitReviewChanges board (Git & GitHub, board 12)
opens a changed file under its row in the Changes tab: a code well of
hunks, each line with its number, added and removed lines in their tones,
and a range of lines selected by clicking and shift-clicking, to comment
on. Commenting needs a pull request (GitHub, a later slice). ADR 0015
lists the changed files of the followed thread; nothing showed what
changed in one.

A diff is observed data, as the status is: what the folder holds now
against the last commit. A client must not run git (ADR 0001), and the
daemon should send data a client only draws.

## Decision

- **A query, like reading a transcript page or drafting a commit
  message.** `read_file_diff { request_id, thread_id, path, from? }`;
  the reply, `file_diff { request_id, diff }`, `rejected` (no such
  thread, a thread in no project, a path outside the repository) or
  `failed` (git's own words), goes to that connection alone. No command,
  event or effect, nothing stored. It runs off the connection's loop with
  the drafts, so a slow read holds nothing else up.
- **The daemon parses.** `oneiric-git` runs `git diff -M HEAD --
  :(top,literal)<path> [<from>]` in the thread's working folder (the
  empty tree's hash for a repository with no commit; `--no-optional-locks`,
  no colour, external diff or text conversion, fixed `a/` `b/` prefixes)
  and parses it into hunks of lines, each with its old and new number;
  a line with no line ending is marked, a `\r` before the `\n` dropped.
  The client gets data and draws it. `from`, the rename the status
  reported, lets git pair the two paths; a rename git cannot pair shows
  as the new file.
- **An untracked file is read from disk** once `git ls-files --others
  --exclude-standard` lists it (so an ignored file is never read), every
  line added; a symbolic link shows its target, never what it points at.
  A NUL in its first 8,000 bytes makes it binary, as git decides.
- **Capped.** At most 10,000 lines and 1 MiB of text, then `truncated`;
  a line over 2,000 bytes is cut and ends in `…`. A binary file has no
  lines. A file that no longer differs has no hunks.
- **Re-read with the status.** The desktop app opens a file under its row
  and asks for its diff; each new status re-asks for the open files it
  still lists (and closes those it does not), keeping the old diff on
  screen until the new one comes.
- **The board's lines, two gutters.** Each line shows its old and new
  numbers in two narrow gutters (the board draws one), so a removed line
  keeps its number. Lines, hunk headers and notes are rows of the
  Changes tab's one virtualized list.
- **Selection without comments.** Clicking a line selects it,
  shift-clicking another in the same file selects the range, clicking
  the one selected line clears it; selected lines are drawn in the
  accent with a bar at their left edge. The board's comment box and its
  "+" are left out, not disabled: they come with pull requests.

## Alternatives rejected

- **The raw unified diff to the client**: every client would parse it
  (and the iOS client in Swift again), against "behaviour belongs in the
  daemon".
- **Diffs in `git_status`**: every status would carry every file's
  lines, read whether anyone opens them or not.
- **The whole diff of the folder at once**: one big file would hold up
  every other; per file is what the board opens.
- **libgit2 or gitoxide**: ADR 0014's reasons; the CLI honours the
  user's `core.autocrlf` and attributes.

## Consequences

- Protocol 1 gains `read_file_diff` and `file_diff`, additively.
- Git's own output is read whole before it is cut, so a very large
  tracked file costs the daemon its diff's size in memory for a moment.
- Not yet: syntax highlighting, expanding context around a hunk,
  comments and reviews (with GitHub), and a side-by-side view.
