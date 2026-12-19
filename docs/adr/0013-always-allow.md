# 0013: "Always allow" sends Claude its own suggestion, and a thread keeps its permission mode

Status: accepted (2026-12-19)

## Context

An approval offered Allow (this once) or Deny, so the same kind of call
asked again and again. The user wants an "Always allow" choice that makes
the same kind of request stop asking.

What `claude` 2.1.352 offers (`sdk.d.ts` in
`@anthropic-ai/claude-agent-sdk` 0.3.352, which matches it):

- `can_use_tool` carries `permission_suggestions`: "Suggestions for
  updating permissions so that the user will not be prompted again for
  this tool during this session. Typically if presenting the user an
  option 'always allow' or similar, then this full set of suggestions
  should be returned as the `updatedPermissions` in the PermissionResult."
  Each is a `PermissionUpdate`: `addRules` (rules such as
  `Bash(npm test:*)`, `{toolName, ruleContent}`), `replaceRules`,
  `removeRules`, `setMode`, `addDirectories`, `removeDirectories`, each
  with a destination: `session` (in memory), `localSettings` (the
  project's `.claude/settings.local.json`), `projectSettings`,
  `userSettings` or `cliArg`.
- An allow answer takes `updatedPermissions` and
  `decisionClassification: "user_permanent"` for "always allow".
- Some requests must not offer a lasting grant:
  `suppress_always_allow_rule` ("Hosts rendering approve options should
  omit any persistent-rule affordance when set"), `auto_mode_unchecked`
  ("permission updates sent with it are dropped"); and a request forced by
  the user's own ask rule (`matched_ask_rule`) is one the user wants to be
  asked about.
- The recordings show two kinds: an edit or a new file suggests
  `setMode acceptEdits` for the session; a command
  (`cargo test 2>&1 | tail -n 30`) suggests the rule `Bash(cargo test *)`
  for `localSettings`.
- Rules and modes for the session live in the process only: a `claude`
  oneiric stops when idle and reopens with `--resume`, or one that dies
  with the daemon, has lost them.

How others do it:

- **Claude's own terminal app** and **Zed** (whose Claude adapter,
  `claude-agent-acp`, ports Claude's wording in
  `src/permissions/options/*.ts`) send the suggestions back unchanged:
  "Yes, allow all edits during this session", "Yes, and don't ask again
  for `cargo test` commands" (written to the project's
  `.claude/settings.local.json`), and no such option when there is no
  suggestion it can word, or the request says not to.
- **T3 Code** (`ClaudeAdapter.ts`, `permissionResultFromDecision`) turns
  every suggestion into a session one ("Always allow this session"),
  adding a rule for the whole tool when there is none; it is lost with
  the process.
- **Orca** has permission presets per new session (Manual, Auto, Yolo)
  and no "always allow" of its own.

## Decision

The user chose each of these (2026-12-19):

- **Claude's suggestion, unchanged.** "Always allow" is offered only when
  Claude suggests a grant oneiric can word as one: every suggestion
  `setMode acceptEdits` for the session ("Allow all edits"), or every one
  `addRules` with `allow` for the folder's own settings (`localSettings`;
  "Always allow `cargo test`", the rules' content without its trailing
  wildcard, a fetch's domain, or the tool's name). Anything else
  (directories, deny rules, other modes, rules for the session alone or
  for files the settings window does not list, a mix) and a
  request that says not to (`suppress_always_allow_rule`,
  `auto_mode_unchecked`, `matched_ask_rule`) offers nothing; oneiric never
  makes up a rule of its own. Chosen, the `Run` answers `allow` with the
  input, Claude's suggestions as `updatedPermissions` exactly as they
  came, and `decisionClassification: "user_permanent"`.
- **Rules are Claude's, where Claude keeps them.** A command's rule goes
  to the project's `.claude/settings.local.json` (Claude writes it, and
  `claude` in a terminal in that folder uses it too); oneiric keeps no
  copy of its own. The settings window lists them and removes them (see
  "Seeing and removing the rules" below).
- **Accepting edits is the thread's own mode.** "Allow all edits" also
  makes `acceptEdits` the thread's own permission mode, kept in the log
  (`PermissionModeSet`, `Thread::permission_mode`, the row's
  `permission_mode`) and passed to every later start of its `claude`
  (`RunTurn` and `ResumeTurn` carry it) instead of the setting's. The
  live `claude` switches with the answer itself. Approving a plan in a
  mode (the plan card's `ApprovePlan`) records that mode the same way,
  so a thread no longer drops back to the setting's mode (`plan`, say)
  when its `claude` is started again. The composer shows the thread's
  own mode as a chip; a thread that follows the setting shows none.
- **The core keeps only what the thread must remember.** The request
  carries what "always allow" would grant (`ApprovalRequest::always`:
  accepting edits, or rules with their words), `decide` takes
  `AllowAlways` only for a request that offers it, and the outcome is
  `AllowedAlways`, which the transcript shows on the call's row ("Always
  allowed"). Schema 12 stores these.

## Considered options

- **Session only** (T3 Code): nothing outside oneiric changes, but the
  grant is gone 10 minutes after the thread goes idle, or at a restart,
  without the user seeing it go.
- **Rules kept by oneiric and passed at each start**
  (`--settings {"permissions":{"allow":[…]}}`), per thread or per
  project: survives restarts and writes nothing into the user's repo, but
  keeps a second copy of Claude's rules that Claude in a terminal does not
  see. The user preferred Claude's own file.
- **Claude's user settings** (`~/.claude/settings.json`): one list, but
  each rule then allows the command in every project, broader than Claude
  suggested.
- **A rule for the whole tool when Claude suggests none** (T3 Code):
  offers the button more often, by inventing a grant broader than any
  Claude would make; AGENTS.md has adapters declare only what the
  provider has.
- **Accepting edits for the session only, as suggested**: nothing new to
  store, but it ends silently when the `claude` is reopened, and the mode
  chip could not show it truthfully.

## Consequences

- Claude, not oneiric, writes `.claude/settings.local.json` in the
  project, outside oneiric's state. That Claude writes it on this answer,
  and how it words the rule there, is what only a live run confirms: the
  recordings have the suggestions but no answer that sends them back.
- A thread in no project runs in the home folder, so a rule Claude saves
  there lands in `~/.claude/settings.local.json`.
- A mode Claude enters by itself (its `EnterPlanMode` tool) is not the
  thread's own and is not recorded.
- The setting `providers.claude.permissionMode` now applies to a thread
  only until it keeps a mode of its own.

## Seeing and removing the rules (2026-12-19)

The user chose to see them in Settings → Providers → Claude, as one list
not grouped by project, each rule naming its project (board 36).

- **Read from Claude's files, as asked.** A client sends
  `read_allow_rules`; the daemon reads `permissions.allow` from
  `.claude/settings.local.json` in each project's root (archived projects
  too, in the order they were created) and in the home folder, where
  threads in no project run, and answers `allow_rules`: each rule as
  Claude wrote it, what it covers (the same words as the approval's
  button), its project and folder, and a problem for a file it could not
  read. The desktop asks on every connection and on Check again; a rule
  Claude saves while the window is open shows after that. The rules are
  not an event and not kept: Claude's file is where they live.
- **Remove edits that file.** `remove_allow_rule { folder, rule }` takes
  the one rule out of `permissions.allow`, keeping the rest of the file
  and its keys in their order (written beside it and renamed over it),
  then answers with the rules again. The daemon refuses a folder that is
  not a project's root or the home folder, whatever a client names.
- **What the adapter may read.** `oneiric-provider-claude` reads and
  writes a folder's `.claude/settings.local.json` and nothing else of
  Claude's: still no credentials, `~/.claude.json` or keychain entries
  (ADR 0008). Its `serde_json` keeps maps in order (`preserve_order`) so
  a removal changes only the rule. Tests point the daemon's home folder
  at a temporary one; `oneiricd` uses the user's.
- Whether a running `claude` takes a removed rule back at once, or only
  when it is started again, is not recorded; the list says only that the
  rule is out of the file. A rule already gone is said to be, not taken
  for a removal.
- Claude and oneiric both write that file, with no lock between them: a
  rule Claude saves in the instant between a removal's read and its
  write is lost, and a `settings.local.json` that is a link is replaced
  by a plain file. Both are rare enough to leave until they are seen.
