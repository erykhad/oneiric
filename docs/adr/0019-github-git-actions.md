# 0019: The git button opens, updates and merges a thread's pull request through the user's `gh`

Status: accepted (2026-12-20)

## Context

ADR 0017 made the git button's steps logged git actions (commit, push,
pull) and left GitHub's for later; ADR 0018 made each thread's pull
request observed data, read through the user's own `gh` in one batched
query. The design canvas's Git & GitHub page draws what comes next:

- board 2, the git button's states: "Commit, push & open PR", "Push &
  open PR", "Commit & push" while a pull request is open, "Update branch"
  (GitHub rebases the branch onto main and it is pulled here, so nothing
  is force-pushed; menu: "Merge main in instead"), "Squash and merge"
  once approved with green checks (menu: "Merge commit", "Rebase and
  merge"), and a chain's progress: steps done, the one running, those to
  come;
- board 3, "New pull request" in the Pull requests panel: a title and a
  description written by Claude, "Draft", and the chain's button.

Decided with the user before this slice (2026-12-20):

- a pull request's title and description come from a separate cheap
  model call, as commit messages do (ADR 0016: the user's own `claude -p
  --model haiku`), and the user edits them before it opens;
- "Update branch" is GitHub's own update of the pull request's branch,
  not a rebase here;
- every GitHub call goes through the user's own `gh`.

## Decision

- **GitHub's steps are git actions** (ADR 0017's command, events and
  effect), with the same rules: one at a time, never during a turn,
  messages queued meanwhile, refused for a thread in no project, shown
  as one entry in the last turn, ended failed (not run again) by a
  daemon that stops mid-way. New actions: open the pull request (alone,
  after a push, or after a commit and a push), update its branch (by
  rebase, or by merging the base in), and merge it (squash, merge commit
  or rebase). A chain is one action: its steps are reported as each
  ends, and the button shows what is done, what runs and what is to
  come. The actions that open a pull request carry its text (title,
  description, draft or not), which the core requires a title for. New
  steps: opened #N, #N was already open, GitHub updated #N's branch,
  merged #N.
- **The executor finds the pull request itself.** For each GitHub step
  it reads where the folder's branch is pushed (`push_target`, ADR 0018)
  and asks for that branch's pull request with the monitor's query (one
  point), so it acts on GitHub as it is, never on what a client last saw.
  Then, all through `oneiric-github` with `-R owner/name` and the number,
  so `gh` guesses neither: `gh pr create --head --base --title --body
  [--draft]` (the base is the repository's default branch, `origin/HEAD`);
  `gh pr update-branch <n> [--rebase]`, then `git fetch` until the branch
  moved (up to ten tries a second apart) and `git pull --rebase
  --autostash`, which drops the commits GitHub replaced, keeps commits
  made here since on top and puts uncommitted work back; `gh pr merge <n>
  --squash|--merge|--rebase`, leaving the branch where it is (a thread's
  worktree may have it checked out).
- **The monitor reads GitHub again as soon as a GitHub action ends**,
  whether it got all the way or not, so the button shows the new state at
  once (the executor shares the monitor's `GithubRefresh`).
- **The text is a query.** `draft_pull_request` (like
  `draft_commit_message`, ADR 0016) reads what the branch holds against
  the default branch (its commits' messages since they parted, the diff
  from there to the working tree, uncommitted changes and untracked
  names included, cut at 100 KB) and has the small model write a title
  and a Markdown description (`## Summary`, `## Testing` only when the
  changes show it). The reply names the base too.
- **Board 2's labels come from the status and the pull request**, worked
  out in the client's view model as #68's are, from two more facts the
  daemon sends: which threads' branches go to github.com (`github`'s
  `on_github`, read in the monitor's round from the same push targets)
  and GitHub's `mergeStateStatus` (`merge_state`, one more field of the
  same query; checked against GitHub: still one point, no preview header).
  With `gh` signed in and the branch on GitHub but no pull request open:
  changes are "Commit, push & open PR", commits "Push & open PR", a
  pushed branch "Open pull request". With one open: "Commit & push",
  "Push", "Update branch" when GitHub says it is behind its base, "Squash
  and merge" (the green button) when it is open, approved, its checks
  pass or it has none, and GitHub does not say it is behind, blocked or
  in conflict. The default branch never offers a pull request of its
  own.
- **The editor is a dialog until the Pull requests panel exists.** Board
  3's form (title, description, "Draft", the chain's button and what it
  will do) opens in a dialog from the git button; it moves into the panel
  when that lands. Reviewers and labels come later.

### When GitHub cannot

- **`gh` missing:** the action stops before GitHub with "GitHub's CLI,
  gh, was not found: install it from https://cli.github.com, then run gh
  auth login". Without a signed-in `gh` the client offers no GitHub step
  (the monitor reports no branch on GitHub), so this is reached only if
  `gh` goes away between a read and a click.
- **`gh` signed out** (no account, or a token GitHub refuses): "gh is not
  signed in to GitHub: run gh auth login in a terminal". oneiric never
  signs in itself.
- **A pull request already open** for the branch: none is opened; the
  step says "#N was already open" and the action succeeds (a chain's
  commit and push did what was asked). If one is opened elsewhere
  between the lookup and `gh pr create`, gh refuses in its own words.
- **A merge blocked** by branch protection, a missing review or check,
  or a conflict: the action fails with GitHub's reason ("GitHub will not
  merge it yet: …"), without gh's advice to pass `--auto` or `--admin`,
  which the button does not offer. The button shows "Squash and merge"
  only when nothing seems to stand in the way, but the menu offers
  merging any open pull request, and GitHub decides.
- **No open pull request** to update or merge: "<branch> has no open
  pull request." A branch not pushed to github.com: "This branch is not
  pushed to a repository on github.com."
- **An update that conflicts here** (commits made since the last push
  that clash with the rewritten branch, or uncommitted work that does):
  git stops, in its own words, and the user resolves it as for any pull.

## Alternatives rejected

- **The client passing the pull request's number or URL**: it acts on
  what that client last read, which may be stale or another thread's; a
  one-point lookup costs nothing next to the action.
- **Rebasing onto main here and force-pushing**: the canvas and the user
  chose GitHub's server-side update, which leaves no force-push to get
  wrong and works the same for a merge.
- **Opening the pull request with gh's own `--fill`**: it takes the
  first commit's message; a branch of several commits, or one with work
  not yet committed, deserves the model's summary, which the user sees
  and edits first.
- **Deleting the branch on merge** (`--delete-branch`): a thread's
  worktree may have it checked out; its removal belongs to deleting the
  thread (ADR 0014).
- **A preview header for `mergeStateStatus`**: GitHub answers it
  without one now.

## Consequences

- `SCHEMA_VERSION` 16: eight more stored actions, four more steps and
  the effect's `pull_request`.
- Protocol 1 gains, additively, the actions, their steps,
  `run_git_action`'s `pull_request`, `draft_pull_request` and
  `pull_request_draft`, and `github`'s `on_github` and each pull
  request's `merge_state`.
- `CommitDrafter` gains `draft_pull_request`.
- Not yet: reviewers and labels, auto-merge (`--auto`), "Open without
  pushing" as its own menu entry when the branch is ahead, the Pull
  requests panel's form, and GitHub Enterprise hosts.
