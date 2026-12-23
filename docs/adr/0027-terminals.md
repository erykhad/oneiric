# 0027: The daemon owns every terminal and keeps its screen; clients draw it, commands are told apart by marks, and a CLI agent can be a thread

Status: accepted (2026-12-22)

## Context

The design canvas's Terminal page draws a terminal panel per thread
(board 1), the agent's commands as a read-only tab whose output can be
sent to the agent (board 2), splits and a project's run scripts (board
3), a CLI agent running as a thread in a terminal (board 4) and the
settings (boards 5 and 6). Board 0 compares four IDEs and four ADEs.

What was checked on 2026-12-22, against Zed's source and the others'
docs: Zed's terminal settings and their defaults are as board 5 and 6 have
them; Zed's Terminal Threads run a CLI in a shell, typed as the user
would, and leave the shell when it ends; Conductor gives each workspace
ten ports from `CONDUCTOR_PORT`; VS Code tells commands apart by marks a
shell writes (`OSC 633`, FinalTerm's `OSC 133`) and injects the scripts
that write them. Four of board 0's cells are out of date, none of which
the design rests on: Zed can send a terminal's selection to its agent
(`agent::AddSelectionToThread`), and its agent's commands are visible;
T3 Code has saved scripts (`t3.json`); Conductor's Big Terminal Mode
survives a restart.

ADR 0001 makes the daemon the owner of terminals. Windows is first: its
pseudo-console (ConPTY) asks its terminal where the cursor is before it
draws anything.

## Decision

- **The daemon keeps the screen, not only the bytes.** `oneiric-pty`
  runs a shell on a pseudo-terminal (`portable-pty`, MIT) and feeds what
  it writes to a headless `alacritty_terminal` (Apache-2.0) with the
  scrollback the settings allow. So a program's questions (`CSI 6n`,
  device attributes) are answered once, with or without a client; a
  client that starts to look gets text that draws the screen as it is,
  cut to the newest 4 MiB, then what the program writes from there; and
  a restart can show it again. Raw bytes replayed from a ring would start
  mid-sequence, answer old questions again and wrap wrong after a resize.
  Zed's own terminal crates are GPL and were not used.
- **A client is an emulator that answers nothing** but colours and the
  clipboard, which only a window knows. `oneiric-ui` draws the same
  `alacritty_terminal` grid with a GPUI element. The planned
  `oneiric-term` crate is not made: only the UI crates may depend on
  gpui, and nothing else would use it.
- **Output never splits a sequence or a character.** What a read cut off
  is held until the rest comes, so a screen taken between two outputs is
  never mid-sequence, and output is plain JSON text.
- **What a program prints is not trusted.** It can be a file from
  anywhere. Sequences, titles, commands and link addresses past a length
  are cut or left out, so no output makes a screen too large to send.
  A folder or a file on another machine is never looked at, which would
  sign in to it. The clipboard is written only for the terminal the user
  works in. A link opens `http`, `https` and `mailto` addresses, and files
  of kinds known to be shown rather than run; any other is shown in its
  folder. The daemon finds the file (`locate_file`), as it knows the
  folder the shell is in.
- **Commands by their marks, carried by the prompt's cells.** Shells
  oneiric knows are started with a script that writes `OSC 133` and `633`
  around each prompt: PowerShell (on its command line, so no execution
  policy is in the way), bash (as its init file, which then reads the
  user's), zsh (as the `.zshenv` of a folder `ZDOTDIR` names, which puts
  the user's back at once, so zsh reads every other file by itself), fish
  (which marks them itself since version 4; a command it starts with adds
  what it does not say, and marks an older one's from its events, without
  touching the user's prompt), cmd (its `PROMPT`, which cannot say how a command
  went, or that one started: that is taken from what is typed). A command
  the shell does not name is read off the screen. A mark becomes a hyperlink
  (`oneiric-prompt:<n>`) on the prompt's cells, so where a command
  starts scrolls, wraps and is cleared with its text, in the daemon and in
  every client, with no line numbers to keep in step.
- **Closing asks if something runs, and the daemon says whether.** A client
  asks to close (`close_terminals` with `ask`), and is told what runs
  instead if something does, so the answer is as of that moment. A shell
  that marks its commands says so itself. Any other shell works without its
  commands told apart, and the system says: on Unix, whether another
  program is in the terminal's foreground (as Orca asks), so what runs in
  the background does not count; on Windows, which has no foreground,
  whether anything started from the shell still runs. A job object tells
  that, since a Git for Windows shell's own tools lose their parent, which
  is why VS Code misses them. Those shells have their tools leave any job
  they may, so this one lets none, until the shell first marks a prompt:
  what it runs is known from its marks then, and may leave. In a shell that
  never does, a program that insists on leaving a job does not start.
  For the list, the system is asked half a second after something is
  typed or drawn. Marks alone (Ghostty) would ask about every idle shell
  that has none.
- **Observed, not logged.** Terminals are no events: no decision reads
  them, and a busy one writes megabytes. What each thread's showed is
  kept in `terminals/thread-<id>.json` in the state directory, written at
  most every 15 s while it changes and as the daemon stops, and dropped
  if it cannot be read. After a restart a thread's terminals open again
  when a client first looks: a new shell under the old scrollback, in the
  folder the last one was in. A command's terminal shows what it showed
  and does not run again by itself. A shell that ends closes its
  terminal, but is kept for 10 s more, since a machine that shuts down
  ends shells before it tells the daemon.
- **They end with their thread**: closed and forgotten when it is
  deleted, before its worktree is removed (Windows refuses while a shell
  is in it); closed but kept when it is archived. They do not end when a
  client looks away.
- **The pseudo-terminal contains its processes**, not a job object:
  closing a pseudo-console ends everything attached to it, and does when
  the daemon dies; elsewhere the session is hung up. What a user starts
  apart from the terminal (a GUI program) outlives it, as in any
  terminal. So `portable-pty` spawns here rather than `oneiric-process`.
- **Every program of a thread gets the same variables**: terminals,
  scripts and Claude with the commands it runs. In order, later ones
  winning: the project's `.env` (terminals and scripts only: it may hold
  secrets the user did not mean to hand an agent), the user's
  (`terminal.env`, which can name oneiric's), a Python virtual
  environment's (terminals and scripts), then `ONEIRIC_WORKTREE`,
  `ONEIRIC_ROOT` and `ONEIRIC_PORT`: the first of ten ports from 20,000
  up, picked by the thread's id so a restart keeps them, or the next ten
  that are free. The variables the Claude adapter's protocol needs cannot
  be changed there. Opening a terminal in a cloned repository must not run
  what is in it, so a `.env` cannot set what decides which programs or
  code run (`PATH`, `PROMPT_COMMAND`, `NODE_OPTIONS`, `GIT_*`, …), and a
  virtual environment that git tracks is not activated. The user is not
  asked whether they trust a project; one that did not come through git
  could still bring an environment along. Those variables are a list
  (`steers`), so it can miss one: asking first is issue #78.
- **Scripts are in `oneiric.json`** at the project's root (JSONC, a
  `scripts` object of names and commands, as `package.json` has), so a
  repository can share them. A thread in a worktree uses its branch's
  file, or the project's if the branch has none. Each runs in the user's
  shell in a terminal of its own, which stays when it ends, with its exit
  code, and is used again the next time. The port a program serves on is
  read from the first local address it prints.
- **The agent's commands are drawn from the transcript** by the same
  emulator, each after a prompt of its own, so they are selected, copied
  and sent as a terminal's are. Claude runs them without a terminal, so
  there is none to attach to: Re-run runs the command in a new one, in
  the shell Claude uses (Git Bash on Windows); "Open as my terminal"
  opens the user's shell with it typed, not run: a command of several
  lines as a paste, or line by line with Shift+Enter in PowerShell. cmd
  can hold only one line, so there it is refused.
- **A CLI agent as a thread** (`create_terminal_thread`,
  `TerminalThreadStarted`): a thread that keeps a command instead of a
  provider session. Its terminal takes the conversation's place, and it
  refuses messages. The command is typed into the user's shell, as Zed
  does, so the shell is there when it ends, and is typed again when the
  terminal is restored.
- **How terminals run is the daemon's settings, how they look the
  client's preferences** (ADR 0006): the shell, the working directory,
  variables, `.env`, the scroll history and restoring are in `settings.json`
  (`terminal.*`); fonts, copying, links and the bell are in `desktop.json`.
  They are grouped and named as Zed's are, where Zed has them. The shell is
  the system's, a program, or a program with arguments; the settings that
  mean something only for some of these say so in the schema
  (`x-oneiric-under`), and show under it then.

## Where this differs from the canvas

- A shell's own prompt is shown, not the board's `eng-412 ❯`, and rows
  are a grid, so there is no gap between commands.
- On Windows the default shell is PowerShell, links open with Ctrl, and
  Option as Meta is not offered (Alt always is Meta there).
- A link to a file the thread changed opens Changes; any other opens
  with its own app, since the app has no file viewer yet.
- Values like the worktree's path are said in words in the settings: they
  differ for each thread.
- The composer's draft has a picker (Claude or Terminal) that starts a
  terminal thread, which the canvas does not draw.
- Board 6's Display settings are not offered. The panel is at the bottom and
  320 px tall until it is dragged; the cursor is a block, or what the program
  makes it; the scrollbar shows while scrolling; a tab has its program's
  title; faint text is brought up to Zed's contrast; and the button has no
  count.

## Alternatives rejected

- **A ring of raw bytes** (T3 Code, tmux-less servers): see above.
- **Cells on the wire**: every client would need no emulator, but the
  protocol would carry every redraw of every program, and selection,
  links and wrapping would each need a round trip.
- **Terminals as events**: the log would hold every byte a build prints,
  forever.
- **Line numbers for commands**: they change with every wrap, clear and
  trimmed line, on each side apart.

## Consequences

- Schema 22 (`terminal_thread_started`). Protocol 1 gains the terminal
  messages (`oneiric_protocol::terminal`), `create_terminal_thread` and a
  thread's `terminal`, additively. "Run by Claude at …" is when the tool
  call started, or its turn for one recorded before that was kept.
- A terminal thread may work in a worktree of its own, from any start point
  (ADR 0022) and with the user's setup script (ADR 0021), whose steps show
  over its terminal: it has no composer. Its command waits while the script
  failed, as messages do, until it is retried or skipped. An issue is not offered to one, as
  it goes with a first message.
- A client that falls behind gets the screens again rather than what it
  missed.
- A terminal has one size, the last client's to say.
- Next: searching a terminal, and notifications (ADR 0032) when one rings
  the bell.
