# 0026: An agent creates threads, and they are on their own

Status: accepted (2026-12-22)

## Context

Work often splits: "fix this here, and do that in a thread of its own".
Until now only the user could start a thread. Claude's subagents are not
that: they work inside a turn, and what they find goes back to the agent
that started them.

T3 Code's agents start child threads that report back and are managed by
their parent; Zed's `create_thread` starts one and returns nothing. The user
wants two clean kinds: a **subagent** does work and reports back, a
**thread** is separate. Nothing in between, so no child threads that report,
no review threads and no button for a review: "spin up a review agent" is a
subagent.

`claude` can be given tools by its host over the pipe it already talks on
(`sdkMcpServers`, then `mcp_message` requests). Recorded with the real
program (`fixtures/claude-code/2.1.352/create-threads*.jsonl`): it finds the
tool by itself, waits at least 150 s for an answer, shows its plan first in
plan mode, lets a subagent call it, and says so when it gives a call up
(`notifications/cancelled`: its turn interrupted, its subagent stopped).

## Decision

- **One tool, `create_threads`, served over the pipe.** It takes a list of
  threads, each a title and a task, and if asked a worktree or a model. No
  port, no other process, no configuration of the user's. `claude` is
  started with the tool allowed, so whether the user is asked is the
  daemon's to decide, in every permission mode.
- **A created thread is one the user could have started**: in its creator's
  project, with its task as the first message, in the permission mode, model
  and effort its creator has then. It works in a worktree if the agent says
  so, else as the user's last new thread in that project. A worktree starts
  from the commit the creator's folder is at when it asks
  (`StartFrom::Commit`), whatever branch its agent has switched to; changes
  not committed are not in it.
- **It may do no more than its creator.** One that keeps no permission mode
  of its own gives the mode its `claude` runs in, not what the user's setting
  has become since. A model nobody chose follows the setting.
- **The creator only creates.** It is answered at once that they were
  created, and nothing after that: not what they do, not that they ended. So
  stopping, archiving or deleting either leaves the other alone, and no
  machinery for results is needed. The tool's description says so and points
  to subagents for work whose result is needed.
- **Nobody is asked, unless they are many.** The user is asked when more
  than 4 created threads would be at work at once, or more than 12 were
  created since they last wrote. Both are counted over the **family** (a
  thread and everything created from it, directly or not): per thread, 4 that
  each create 4 that each create 4 would be 84. The second limit is for a
  thread that creates one whose agent creates the next, which is never many
  at work. A message counts as written once, when the user writes it, not
  when it leaves the queue; a worktree that failed is not at work. One card
  asks for the whole list, each thread opening to its task, since a title can
  say anything; allowed, they are created in the commit that says so, and the
  next request is counted again.
- **What cannot be created is refused as a whole, before anybody is asked**
  (a task with nothing in it, more than 20 in one call, a worktree in no
  project, a turn the user is stopping), and the agent is told why. A call
  `claude` gives up takes its card with it.
- **A thread keeps what created it** (`created_by`: the thread and the tool
  call), to count and so that the call's row in the conversation links the
  threads: "Created 2 threads", each opening one. The sidebar shows them as
  any thread. There is no list of them elsewhere, which would repeat it.

## Consequences

- Schema 21: `created_by`, the request that asks for many, and the kind of
  tool call. A build at 20 would stop counting them.
- A created thread spends the user's plan without a click. The two limits
  are constants (`WORKING_LIMIT`, `UNPROMPTED_LIMIT`), not settings, until
  somebody wants others.
- Several threads in a project's own folder work on the same files, as they
  do when the user starts them.
- A thread's `claude` started before this has no such tool until it is
  started again.
- Every thread's `claude` is told of the tool's name; its description is
  read only when `claude` looks for it.
