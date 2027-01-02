# How checks stay fast

Measured on 2 January 2027 on an 8-core laptop with Windows 11, antivirus on. "With 80 features" is generated code: 60,000 lines and 720 tests.

| Decision | Before | After |
|---|---|---|
| `rust-lld` instead of `link.exe`, build after a UI edit | 13 s | 5.5 s |
| `cargo test` instead of nextest, which starts a process for each test. With 80 features, nothing changed | 6.3 s | 1.1 s |
| The same after an edit of a view | 12.5 s | 7.9 s |
| No test programs without tests in them, tests after an edit | 6.9 s | 5.3 s |
| GPUI optimized for size; tests, build and first start after an edit | 14.9 s | 12.6 s |
| A new worktree gets a copy of the built dependencies, until all is checked | 234 s | 16 s |
| CI on Windows with a cache: dependencies checked on Linux, `D:` for Cargo | 112 s | 62 s |

Windows scans a new program before it starts for the first time. For a test program with GPUI in it that took 3.5 s, as much as building it. So fewer and smaller programs matter more here than faster compiling.

Each worktree needs about 2.7 GB for its target folder. Remove worktrees that are done.

## Tried and left out

- **One target folder for all worktrees.** Cargo took the code of one worktree for that of another, and a broken test passed (rust-lang/cargo#12516).
- **sccache.** A second worktree needed 168 s, the copy 46 s, and later 16 s.
- **GPUI as a DLL.** It links only with optimized dependencies, which makes the first build 7 minutes, and saves less than a second for each edit.
- **All dependencies optimized.** Another second for each edit, but a first build of 5 minutes instead of 3.5.
- **More UI crates.** With 80 features, four crates were as fast as one.
- **Clippy and the tests at the same time.** No gain on this laptop.
- **Hot reload with `dx` 0.7.10.** It does not build here, with either linker.
- **Turning off the antivirus on CI.** It is off already.
- **A Dev Drive on CI.** No gain, and its cache did not work.

## Look again when

- gpui-kit is newer than 1.2.0: hide the window of `cargo xtask drive` (see `window.rs`).
- GPUI is newer than 0.3.0: it can draw without a window on Windows too, and tests can change the appearance of the system. Nothing tests yet that the app follows it while it runs.
- the tests reach their budget of 10 s.
