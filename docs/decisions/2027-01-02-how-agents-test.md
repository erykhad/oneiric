# How agents test the app

Seven bugs were put in on purpose, to see what finds them:

| Bug | Tests without a screen | Script in the real app | Screenshot |
|---|---|---|---|
| Wrong order of the appearances | found | found | |
| Button does nothing, theme does not change | found | | |
| Button outside the window | found | found | |
| App does not start | | found | |
| Text in the color of the background | found since `assert_text_is_readable` | | found |
| App ignores a change of the system's appearance | | | |

So each does what the others cannot:

1. **Tests without a screen** for all behavior. They take milliseconds and use the real components.
2. **`cargo xtask drive`** for what only the whole app shows: that it starts, and that all is connected. It uses gpui-kit's driver, which finds elements by name and does not touch the mouse. CI runs every script too.
3. **Looking at the screenshot** for what nobody thought of testing.

Images are not compared with stored ones. They are the same each time on one computer, but not on two.

Five agents then got real tasks in this repository, without other help, and finished in 3 to 15 minutes. A sixth reviewed the repository and proved twelve faults, among them a way in which `setup` could make a broken test pass. What they stumbled over is now in `AGENTS.md` or repaired. Repeat this after large changes: give a new agent a task and ask it for a list of everything that cost it time.
