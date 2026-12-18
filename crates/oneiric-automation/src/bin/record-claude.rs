//! `record-claude`: records the real Claude Code CLI's stream-json and
//! control protocol, one scrubbed `.jsonl` file per scenario, under
//! `<out>/<cli-version>/`. Runs the user's own `claude` on their own login,
//! so every run spends a little of their usage.
//!
//! ```text
//! record-claude [--claude <path>] [--out <dir>] [scenario ...]
//! record-claude --rescrub <file.jsonl or folder> ...
//! record-claude --joined <file.jsonl or folder> ...
//! ```
//!
//! `--claude` defaults to the native `claude` on `PATH` (never a `.cmd` or
//! `.bat`); `--out` to `fixtures/claude-code`; no scenario means all of
//! them. `--rescrub` scrubs committed recordings again in place, after a
//! scrubbing rule was added. `--joined` prints each streamed content
//! block's joined text, one per line as `<file name>:<line>: <JSON
//! string>`, for grepping (a name split across deltas is in no one
//! line). See `fixtures/claude-code/README.md`.

#[cfg(debug_assertions)]
fn main() {
    use oneiric_automation::claude_record::{self, scenarios};
    use std::path::PathBuf;

    let mut claude = None;
    let mut out = PathBuf::from("fixtures").join("claude-code");
    let mut names = Vec::new();
    let mut args = std::env::args().skip(1).peekable();
    let mode = args
        .peek()
        .filter(|a| *a == "--rescrub" || *a == "--joined")
        .cloned();
    if let Some(mode) = mode {
        let mut files = Vec::new();
        for path in args.skip(1).map(PathBuf::from) {
            if path.is_dir() {
                let entries = std::fs::read_dir(&path).unwrap_or_else(|err| fail(&err.into()));
                let mut found: Vec<PathBuf> = entries
                    .filter_map(|entry| entry.ok().map(|e| e.path()))
                    .filter(|p| p.extension().is_some_and(|e| e == "jsonl"))
                    .collect();
                found.sort();
                files.extend(found);
            } else {
                files.push(path);
            }
        }
        if files.is_empty() {
            usage();
        }
        for file in &files {
            if mode == "--rescrub" {
                claude_record::rescrub(file).unwrap_or_else(|err| fail(&err));
                eprintln!("rescrubbed {}", file.display());
            } else {
                print_joined(file);
            }
        }
        return;
    }
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--claude" => claude = Some(PathBuf::from(args.next().unwrap_or_else(|| usage()))),
            "--out" => out = PathBuf::from(args.next().unwrap_or_else(|| usage())),
            "-h" | "--help" => usage(),
            name if scenarios::ALL.iter().any(|s| s.name == name) => names.push(name.to_owned()),
            _ => usage(),
        }
    }
    let claude = claude_record::find_claude(claude).unwrap_or_else(|err| fail(&err));
    let version = claude_record::claude_version(&claude).unwrap_or_else(|err| fail(&err));
    let dir = out.join(&version);
    eprintln!("recording Claude Code {version} into {}", dir.display());
    let mut failed = Vec::new();
    for scenario in scenarios::ALL
        .iter()
        .filter(|s| names.is_empty() || names.iter().any(|n| n == s.name))
    {
        eprintln!("{}: recording", scenario.name);
        match claude_record::record(&claude, scenario, &dir) {
            Ok(path) => eprintln!("{}: wrote {}", scenario.name, path.display()),
            Err(err) => {
                eprintln!("{}: did not complete: {err:#}", scenario.name);
                failed.push(scenario.name);
            }
        }
    }
    if !failed.is_empty() {
        eprintln!("incomplete (their files say why): {}", failed.join(", "));
        std::process::exit(1);
    }
}

/// Print each streamed block of the recording at `file`, joined.
#[cfg(debug_assertions)]
fn print_joined(file: &std::path::Path) {
    use oneiric_automation::claude_record::scrub::streamed_blocks;

    let text = std::fs::read_to_string(file).unwrap_or_else(|err| fail(&err.into()));
    let lines: Vec<&str> = text.lines().collect();
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    for block in streamed_blocks(&lines) {
        let joined = serde_json::Value::String(block.joined());
        let line = block.lines.first().map_or(0, |i| i + 1);
        println!("{name}:{line}: {joined}");
    }
}

#[cfg(debug_assertions)]
fn usage() -> ! {
    let names: Vec<&str> = oneiric_automation::claude_record::scenarios::ALL
        .iter()
        .map(|s| s.name)
        .collect();
    eprintln!(
        "usage: record-claude [--claude <path>] [--out <dir>] [scenario ...]\n       record-claude --rescrub <file.jsonl or folder> ...\n       record-claude --joined <file.jsonl or folder> ...\nscenarios: {}",
        names.join(", ")
    );
    std::process::exit(2);
}

#[cfg(debug_assertions)]
fn fail(err: &anyhow::Error) -> ! {
    eprintln!("record-claude: {err:#}");
    std::process::exit(1);
}

#[cfg(not(debug_assertions))]
fn main() {
    eprintln!(
        "record-claude is a dev-only binary; build it without --release (or use `just record-claude`)"
    );
    std::process::exit(2);
}
