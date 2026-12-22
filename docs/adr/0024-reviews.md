# 0024: A review runs in a child thread and reports once

Status: accepted (2026-12-22)

## Context

An agent that wrote a change is a poor judge of it: it has its own reasons
in its context. The user wants a second agent, with a fresh context, to
read what a thread changed, and what it finds to go back to the thread
that made the change without being copied over. Later, agents will start
threads of their own; a review is the first case of one thread started for
another, so its shape has to carry those too.

How others do it (researched with the user, 2026-12-21):

- **T3 Code**: an agent delegates a task to a child thread, with a role
  (`review` only adds a line to the prompt). A child inherits its parent's
  mode and may not exceed it (`delegatedTaskModes.ts`). A result is
  delivered through a ledger of its own, since child and parent may run in
  different processes.
- **Orca**: launches its workers with its normal, unrestricted flags.
- **Codex**: `/review` is not available while a task runs.

## Decision

- **A child thread names its parent at creation.** `thread_created` has the
  `parent`: the thread it is for and its role there. The link never changes,
  so it is no event of its own. The one role today is a review of a change
  source (ADR 0018's: uncommitted, since a base, a commit, a turn). A
  thread an agent starts will be another role. A review cannot be reviewed.
- **A review is otherwise a thread like any other**: a row, a transcript,
  approvals on its own row, Stop, Retry, messages. It runs in the parent's
  working folder with a provider session of its own, on the parent's model
  unless the client names one.
- **It runs in the parent's permission mode**, as that is when the review
  starts. It is told to report, not to edit files and not to commit; it may
  run checks and tests. That is an instruction, not a guarantee. Rejected,
  as the user decided: a read-only mode of its own (a set of tools and flags
  that cannot write). It could not run the tests, and T3 Code and Orca do
  without one. Plan mode was rejected too: it can end in a plan to accept
  where a reply is wanted.
- **It starts only while the parent is quiet**: when git could run in the
  parent (`git_folder`'s rule: no turn, no git action, not archived, a
  repository, a ready worktree). A half-written change gives false findings.
  The parent may work on once the review has started.
- **The daemon fixes the change before the thread exists.** On
  `start_review` the server resolves the source to two git objects
  (`Git::review_range`), pinned under the parent's own refs
  (`refs/oneiric/threads/<parent>/reviews/`) until the parent is deleted,
  and only then submits `StartReview`. So a review of nothing, or of a
  branch that does not exist, is a refusal and leaves no thread, and there
  is no "preparing" state to recover. Rejected: naming only the branch,
  which moves while the reviewer reads; and a worktree per review, which
  costs disk and setup.
- **The daemon writes what the reviewer is asked**, its brief: the parent's
  title and the user's own messages (each cut at 2,000 characters by its
  middle, 8,000 in all; an issue the thread started from is in the first),
  the two objects with the `git diff` and `git show` that read them, the
  files changed (at most 200), and how to report. The parent agent's own
  replies are left out on purpose: the reviewer should judge the code, not
  the explanation. The brief is kept as the review's first message, with the
  origin `brief`.
- **Findings return by themselves, in the commit that ends the review.** The
  first turn of a review that completes with text reports it: the decision
  that records the turn's end also starts the parent's next turn with that
  text, or puts it in the parent's queue. One transaction, so findings are
  neither lost nor sent twice, and there is no delivery effect, status or
  retry. Rejected: an outbox effect (a second commit, so a gap to recover)
  and a ledger as T3 Code's (needed only between processes). A review that
  fails, is stopped or ends with no text reports nothing and does not wake
  the parent; retried or written to, it reports when a turn completes. It
  reports once.
- **The first completed turn is the report, and its last message is what
  goes.** A turn goes on while a subagent it started in the background runs,
  so a remark when that ends would take the place of findings written before
  it: the brief says to finish everything first, and to repeat the findings
  in anything written after them. Rejected: sending the turn's first message,
  which is often only "waiting for my subagents".
- **A review's plan is sent back at once.** In plan mode a reviewer may end in
  a plan to accept. Nothing would reach the parent while it waited, and
  accepting it would have the review edit the parent's folder and report
  that. So the daemon answers it, once a turn, by asking for the findings as
  text; a second plan in the same turn waits for the user, so a reviewer that
  insists cannot go on forever.
- **Findings are a message with an origin, not the user's.** Messages say
  who they are from (`origin`: the user, a brief, a review). Findings wake an
  idle thread; they join the queue of one at work; and they never resume a
  paused queue, so a thread the user stopped, or one that failed or hit a
  limit, keeps them until the user goes on. An archived thread keeps them
  too, and sends none until it is back. They can be sent now or removed, not edited.
- **The parent decides what to do with them.** Claude reads findings after
  words of the daemon's that say whose they are, that they approve nothing
  on the user's behalf, and to check each against the code, fix what is
  right and in scope, and ask the user where the user decides. The
  transcript keeps the findings alone.
- **A review's state is worked out from its own thread** (running, reported,
  failed, stopped, usage-limited) and sent on its row. The parent's row on
  the wire says nothing of its reviews: they are the rows that name it.
- **No turn snapshots for a review.** The parent's edits meanwhile must not
  be counted as its own. What a reviewer edits all the same is in the
  parent's uncommitted changes. Git actions and staging are refused in it;
  they are the parent's.
- **A thread's reviews are deleted with it, not archived with it.** A review
  is about that thread's changes, and its folder may be going too. The
  delete names the reviews the user was shown and is refused if there are
  others, as a project's is for its threads (ADR 0007); the reviews go
  first, so a reviewer is stopped before its folder is removed. Deleting a
  review leaves the findings where they are, under the title it had.

## In the desktop (2026-12-22)

- **Review is a button in the Changes header**, and reviews the source the
  header shows, so there is nothing to fill in. It is dimmed, and says why,
  while a turn or git runs, the worktree is not ready, nothing changed, or a
  review is being started; the daemon's rule still decides, and its refusal
  shows in the banner. It is not there without a project or a repository, or
  in a review.
- **A thread's reviews are rows of its subagents pane**, among its tasks, as
  the user decided, and once one has started the right pane shows them. A row
  opens the review's thread in the centre, as a review is a whole thread, not
  a conversation to read beside another.
- **A review has no row in the sidebar.** Its parent's is highlighted while
  the review is shown, and says "Review needs approval" (or "needs answer")
  when one waits for the user, over what the parent does but not over what
  the parent itself needs. While its parent is archived, a review at work has
  a row of its own, or what it asks would be out of sight. Search finds
  reviews. An archived review is out of the pane and has a row in the archive,
  or nothing could bring it back.
- **A review leads back to its parent** with a chevron before its title, as an
  opened subagent's header has it. Its Changes tab lists the files, but
  stages nothing and has no git foot. It has no Pull requests panel (ADR
  0023): its folder is its parent's, so are the pull requests found there.
  The brief is folded under "What oneiric asked the reviewer".
- **Findings are a bubble at the left** under "Findings from" and the review's
  name, which opens it while it exists. In the queue they lead with that name
  and have no Edit.

## Consequences

- Schema 19: `thread_created`'s `parent`, `turn_started`'s and
  `message_queued`'s `origin`; a build at 18 refuses the log. It would
  run a review in the project's root.
- Protocol 1 gains `start_review`, the row's `parent`, `origin` on queued
  messages and turn headers, and `delete_thread`'s `child_ids`. A
  `delete_thread` that leaves out a review is now rejected.
- `start_review`'s reply waits for git, so it can come after the replies to
  later commands. A client that disconnects before then may have started no
  review.
- Every review costs a turn on the parent, even one that finds nothing, and
  the parent may start editing with nobody watching. Its own permission mode
  is the guard.
- Findings are another agent's words, and can carry text from the code under
  review. That they approve nothing is an instruction to Claude, not a
  guarantee.
- After a crash, a parent woken a moment earlier offers Retry, and the
  retry sends the findings again, as findings.
