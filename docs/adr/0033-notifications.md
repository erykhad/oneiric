# 0033: The daemon says what there is to tell; each client notifies through its own system

Status: accepted (2026-12-23)

## Context

A turn takes minutes, and an agent that asks for an approval does nothing
until it is answered, so the user looks away and has to be told. Other apps:

- **Zed** notifies when a turn ends or a tool needs confirming, unless its
  window is active with the thread, or the list of threads, in view. One
  setting (`notify_when_agent_waiting`: always, never) and one for a sound,
  off by default. In late 2026 it replaced its own popup windows with the
  system's notifications.
- **VS Code** has a setting for confirmations and one for replies, each off,
  while its window is not focused (the default), or always.
- **Codex's app** has the same three for a turn's end, and approvals and
  questions apart. It goes by whether its window is focused, and users
  report missing chats that end while they read another.
- **Cursor** has one switch for system notifications and one for a sound.

GPUI posts the system's own notifications (toasts on Windows, the
Notification Center on macOS), replaces and takes back one by its tag, and
says when one is clicked. On Windows that is only as long as the app runs,
and its toasts are always silent. It names no toast activator either, which
Microsoft documents as what has the notification center keep a desktop app's
toasts (Windows 11 build 26300 keeps them without).

## Decision

- **The system's notifications.** No popup windows of our own. They follow
  the user's Do Not Disturb, and the system's settings can silence them. On
  macOS they are GPUI's.
- **On Windows, toasts of our own** (`oneiric::notify::toasts`), through the
  `windows` crate that GPUI already brings, for what GPUI leaves out:
  - *They stay in the notification center* until the user has seen the
    thread. For that the app names a toast activator, a COM class that does
    not exist, as Microsoft documents for apps without a COM server.
  - *A click opens a link*, `oneiric://<daemon>/thread/<id>`, the one kind of
    click such an app has. Windows runs the launcher with it, whether the app
    runs, has quit or has crashed. The program it starts hands the link to
    the app that runs, over a named pipe, or becomes the app and opens the
    thread.
  - *The sound is the toast's*, so Windows plays it: the one the user chose,
    and none in Do Not Disturb or when its settings mute the app.
- **A link can only show a thread.** Any web page can open one. One to a
  thread in the archive does nothing, since opening that would unarchive it.
  The daemon it names only says which running app it is for: the app never
  connects to it, and starts only for one to its own default. `--open` takes
  the link and no other option, so a link that breaks out of its quotes
  brings none.
- **The pipe has no guard against other accounts of the machine.** One
  could keep clicks from arriving, no more; the daemon's loopback port, with
  no login yet, is open to them anyway. To be looked at again with pairing.
- **The daemon says what there is to tell; the client, whether to tell it
  here.** A thread's row already lists what its agent asks (`approvals`).
  It now also has `ended_turn`: the number of its last turn, if that ended
  by itself. It is left out when the user stopped the turn, when the
  daemon's own stop cut it off, and when a queued message goes next. A
  client cannot tell these from `status`: a stopped turn leaves the thread
  as idle as a finished one, and a client gets a row after each event, so
  an idle one also between a turn's end and the queued message that
  follows. Which notifications a person wants, and what they are looking
  at, differ by device, so they are the client's.
- **What is told**: each new request of an agent (a tool, a question, a
  plan, threads to create), a worktree that could not be set up, since its
  messages wait until the user says how to go on, and each turn that ends by itself (finished,
  failed, stopped at a usage limit). A wait for a usage limit that goes on
  by itself is neither. An archived thread is never told of.
- **Unless the user sees it.** The thread shown in the active window says it
  itself. Any other is told of even while the app is in front, since the
  sidebar has no mark for what was not read; "While you’re using Oneiric"
  turns that off.
- **One for each thread, only while it is true.** A newer one replaces it.
  It goes when the user opens the thread or comes back to it, when it or its
  project is archived, when every request is answered, when the next turn starts, and when notifications
  are turned off. A click brings the window forward and opens the thread.
- **What the app finds when it starts is old news.** Notifications an
  earlier run left stay while they are true and the thread is not seen. What
  happened while its connection to the daemon was gone is told once it is
  back.
- **Client preferences, on the General page**: a main switch, and under
  it when a thread needs you, when a turn ends, while the app is in front,
  and a sound (off at first). They are in
  `desktop.json`, as another device has its own.
- **An identity for Windows.** It shows notifications only for an app it
  can name: `Oneiric.Oneiric`, which the installer gives the Start menu
  shortcut too. A development build is `Oneiric.Oneiric.Dev`, with links
  of its own (`oneiric-dev:`), which only reach a running one. The app says
  who it is, and that it opens those links, in the user's registry at each
  start, as updates run no installer; uninstalling removes both.

## Considered options

- **Notifications sent by the daemon.** They would come with every window
  closed, but the daemon does not know what the user is looking at, and may
  one day run on another machine.
- **A client working out ends from `status`.** Wrong for stopped turns and
  queued messages, as above, and each client would have to get it right.
- **GPUI's toasts, and a real sound from the app.** Windows says whether it
  is in Do Not Disturb, but not every way in which the user silenced the
  app, and clicks would still die with the app.
- **Taking the notifications back when the app quits.** No dead clicks, but
  the user loses what they had not seen, and a crash leaves them.
- **A COM server as toast activator.** Clicks would reach the running app
  directly, but registering one takes unsafe code, which this workspace
  forbids, and a link does the same.
- **Allow and Deny on the notification.** Left out: a command should be
  read in full before it is allowed, and a notification cuts it short.

## Consequences

- With every window closed nobody is told: the daemon goes on, and the app
  is what notifies. A tray icon could change that.
- Tests post through GPUI's test platform, which our toasts pass by. Their
  content, links and handover have tests of their own; that Windows keeps
  them, one run by hand (`real_notification_center`).
- macOS shows notifications only for an app in a bundle, which comes with
  the macOS app. There the sound is still the app's to play, in a Focus too,
  and clicks still need the app running.
- Terminals do not notify yet: a bell reaches only the clients that follow
  the thread (ADR 0027).
