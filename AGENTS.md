# oneiric

A desktop app in Rust and GPUI, for Windows first and macOS too.

## Commands

- `cargo xtask setup`: once in every new clone or worktree, before the first build. It copies built dependencies from another checkout, which saves minutes, and makes Git check what you push.
- `cargo xtask check`: formats, lints and tests everything. About 6 s after an edit, 15 s the first time in a worktree. Run it before you commit and before you say that you are done. CI runs the same, `cargo xtask drive` and `cargo xtask check-release`, on macOS only after a merge to `main`. The last one you need only if you used something that exists for tests.
- `cargo xtask test <filter>`: only the tests whose names contain the filter.
- `cargo xtask drive [<script>]`: builds the real app, uses it as the script says and takes screenshots, in about 5 s. After a change that a user can see, extend or add a script in `crates/oneiric/drive/`, run it, and look at the images in `target/xtask/`. [drive.rs](crates/xtask/src/drive.rs) lists what a script can say.
- `cargo xtask source <crate>..`: prints where the source of dependencies is.

Compile only through these. A plain `cargo build` or `cargo test` has other features, and so Cargo builds GPUI a second time, which takes minutes. So can a new dependency by turning on a feature of a crate that GPUI uses, such as `windows-sys`: `check` then prints what it `built`. Prefer the standard library, or a crate that `cargo tree` shows already, to a new one.

## Where code goes

- `oneiric-core`: everything the app decides. No GPUI, files, network or clock; the time and the like come in as arguments.
- `oneiric-ui`: views, one file per feature. They show what the core decides. Their tests are in `tests/it/`, one file per feature too, and click and type as a user does.
- `oneiric`: starts the app. Nothing else.
- `xtask`: the commands above.
- Files, network and other programs have no place yet. The first to need one adds a crate named after what it does, such as `oneiric-settings`, without GPUI, and updates this line. The UI calls it in `cx.background_spawn(..)`; on quitting, only `cx.on_app_quit` waits for it, 200 ms at most, and by then the views of a closed window are gone, so keep outside them what must be saved. Whatever saves files does so in the folder `ONEIRIC_DATA_DIR` if that is set: `drive` sets it to an empty one.

Apart from that, add a crate only when a second one needs the code. More UI crates do not build faster: with 80 features it made no difference.

## GPUI

This is GPUI 0.3 through gpui-kit 1.2, which is newer than what you remember. Before you use an API, find it in the source (`cargo xtask source gpui gpui-base gpui-component gpui-kit`) or at <https://gpui-kit.com/docs/>.

- Import GPUI from `gpui_kit`, never as its own dependency.
- Take every color from `cx.theme()`, and call `assert_text_is_readable` in the view's test for each appearance. It does not see text in an `Input` or a `StyledText`.
- Tests and scripts find an element by its `.id(..)` if it also has `.test_support()`, from `gpui_kit::TestSupportExt`. Most components of gpui-kit have it.
- Keys that work in the whole app: `cx.bind_keys` and `cx.on_action`. An element's `.on_action` hears nothing while nothing has the focus. `KeyBinding::new` panics on `secondary-`; `KeyBinding::load` knows it.
- Change the size of everything through `font_size` and `mono_font_size` of the theme, with `Theme::update`. gpui-kit overwrites `set_rem_size` in every frame.
- Tests never sleep. Advance the test's clock with `cx.executor().advance_clock(..)`.

## Rules

- When documentation and code disagree, follow the code and report the mismatch.
- Comment only what the code cannot say: a reason, a trap, a measurement. Never repeat a name or what the next line does.
- Do not change code that your task does not need. Report what else you find.
- When you fix a bug, write the test first and see it fail. If no test can see it, show a screenshot from before and one from after.
- Never weaken or delete a failing test to make it pass.
- Other agents work on this computer and in this repository at the same time:
  - Never end a process by its name. End only what you started.
  - Never point two worktrees at one target folder. Cargo then mixes them up, and broken code passes.
  - In a list that grows, put each entry on its own line, in alphabetical order. Never keep a count by hand, or a number that each change raises by one. Name migrations and decisions by date and topic.
- Put plans, notes and temporary files in `.scratch/`, which Git ignores.
- Write down a decision that the code cannot explain, as a short file in `docs/decisions/`.

## Working with other agents

- One agent writes. Use several at once to read, search or compare, and to write only when the parts touch different files; then each gets its own worktree.
- For a risky change, let a new agent that did not write it review it without editing. It must prove each finding, and only findings about this change are fixed here.
- A pull request goes to `main` and does one thing. Do not collect work on a long-lived branch. If it conflicts, merge `main` into it here, where Git joins the lists of modules by itself, and run `check` again.
