//! `record-claude`: records the real Claude Code CLI's stream-json and
//! control protocol, one scrubbed `.jsonl` file per scenario, under
//! `<out>/<cli-version>/`. Runs the user's own `claude` on their own login,
//! so every run spends a little of their usage.
//!
//! ```text
//! record-claude [--claude <path>] [--out <dir>] [--hide <word>]... [scenario ...]
//! record-claude --rescrub <file.jsonl or folder> ... [--hide <word>]...
//! record-claude --joined <file.jsonl or folder> ...
//! ```
//!
//! `--claude` defaults to the native `claude` on `PATH` (never a `.cmd` or
//! `.bat`); `--out` to `fixtures/claude-code`; no scenario means all of
//! them but those recorded only when named (the usage-limit ones, which
//! need the login at its usage limit, and `review-read-only`). `--hide` adds a word to hide
//! besides this machine's identity (repeatable). `--rescrub` scrubs
//! committed recordings again in place, after a scrubbing rule was added.
//! `--joined` prints each streamed content block's joined text, one per
//! line as `<file name>:<line>: <JSON string>`, for grepping (a name split
//! across deltas is in no one line). See `fixtures/claude-code/README.md`.

#[cfg(debug_assertions)]
fn main() {
    use oneiric_automation::claude_record::{self, Identity, scenarios};
    use std::path::PathBuf;

    let mut claude = None;
    let mut out = PathBuf::from("fixtures").join("claude-code");
    let mut names = Vec::new();
    let mut hidden = Vec::new();
    let mut mode = None;
    let mut paths = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--hide" => hidden.push(args.next().unwrap_or_else(|| usage())),
            "--rescrub" | "--joined" if mode.is_none() && names.is_empty() => mode = Some(arg),
            "--claude" if mode.is_none() => {
                claude = Some(PathBuf::from(args.next().unwrap_or_else(|| usage())));
            }
            "--out" if mode.is_none() => {
                out = PathBuf::from(args.next().unwrap_or_else(|| usage()))
            }
            "-h" | "--help" => usage(),
            _ if arg.starts_with("--") => usage(),
            _ if mode.is_some() => paths.push(PathBuf::from(arg)),
            name if scenarios::ALL.iter().any(|s| s.name == name) => names.push(name.to_owned()),
            _ => usage(),
        }
    }
    if let Some(mode) = mode {
        let mut files = Vec::new();
        for path in paths {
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
        let identity = Identity::of_this_machine(hidden);
        for file in &files {
            if mode == "--rescrub" {
                claude_record::rescrub(file, &identity).unwrap_or_else(|err| fail(&err));
                eprintln!("rescrubbed {}", file.display());
            } else {
                print_joined(file);
            }
        }
        return;
    }
    let identity = Identity::of_this_machine(hidden);
    let claude = claude_record::find_claude(claude).unwrap_or_else(|err| fail(&err));
    let version = claude_record::claude_version(&claude).unwrap_or_else(|err| fail(&err));
    let dir = out.join(&version);
    eprintln!("recording Claude Code {version} into {}", dir.display());
    let mut failed = Vec::new();
    for scenario in scenarios::ALL.iter().filter(|s| {
        if names.is_empty() {
            !s.only_when_named
        } else {
            names.iter().any(|n| n == s.name)
        }
    }) {
        eprintln!("{}: recording", scenario.name);
        match claude_record::record(&claude, scenario, &dir, &identity) {
            Ok(path) => eprintln!("{}: wrote {}", scenario.name, path.display()),
            Err(err) => {
                eprintln!("{}: did not complete: {err:#}", scenario.name);
                failed.push(scenario.name);
            }
        }
    }
    if !failed.is_empty() {
        eprintln!(
            "incomplete (their files, if written, say why): {}",
            failed.join(", ")
        );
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
    let names: Vec<String> = oneiric_automation::claude_record::scenarios::ALL
        .iter()
        .map(|s| {
            if s.only_when_named {
                format!("{} (only when named)", s.name)
            } else {
                s.name.to_owned()
            }
        })
        .collect();
    eprintln!(
        "usage: record-claude [--claude <path>] [--out <dir>] [--hide <word>]... [scenario ...]\n       record-claude --rescrub <file.jsonl or folder> ... [--hide <word>]...\n       record-claude --joined <file.jsonl or folder> ...\nscenarios: {}",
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
