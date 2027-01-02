#![expect(
    clippy::disallowed_methods,
    reason = "xtask has no UI thread that a program could block"
)]

use anyhow::{Context as _, Result, bail};
use std::{
    fs::{self, File},
    path::PathBuf,
    process::{Command, Stdio},
    time::Instant,
};

/// Every command that compiles uses these. With other features Cargo would
/// build GPUI, which takes minutes, a second time.
pub const WORKSPACE: [&str; 3] = ["--workspace", "--features", "oneiric/driver"];

const SHOWN_LINES: usize = 80;

/// The checkout that `cargo xtask` runs in. Cargo sets the variable at each run.
/// The one at compile time would still name the old folder after a move.
pub fn root() -> PathBuf {
    let manifest = std::env::var_os("CARGO_MANIFEST_DIR").map(PathBuf::from);
    let manifest = manifest.unwrap_or_else(|| env!("CARGO_MANIFEST_DIR").into());
    manifest
        .ancestors()
        .nth(2)
        .unwrap_or(&manifest)
        .to_path_buf()
}

pub fn output_dir() -> Result<PathBuf> {
    let dir = root().join("target").join("xtask");
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

pub fn cargo(args: &[&str]) -> Command {
    let mut command = Command::new("cargo");
    command
        .args(args)
        .current_dir(root())
        // Never one that other worktrees use too: see setup.rs.
        .env("CARGO_TARGET_DIR", root().join("target"))
        .env("CARGO_BUILD_WARNINGS", "deny")
        .env("CARGO_TERM_COLOR", "never");
    command
}

pub fn step(name: &str, mut command: Command, hint: &str) -> Result<String> {
    let started = Instant::now();
    // Straight into the file, so that it says where a step hangs.
    let path = output_dir()?.join(format!("{name}.log"));
    let file = File::create(&path)?;
    let status = command
        .stdin(Stdio::null())
        .stdout(file.try_clone()?)
        .stderr(file)
        .status()
        .with_context(|| format!("{name}: could not start {:?}", command.get_program()))?;
    let log = String::from_utf8_lossy(&fs::read(&path)?).into_owned();
    if status.success() {
        say!("ok    {name:<8} {:.1}s", started.elapsed().as_secs_f32());
        let built: Vec<&str> = log.lines().filter_map(built_dependency).collect();
        if !built.is_empty() {
            let names = built[..built.len().min(8)].join(" ");
            say!(
                "      built {} dependencies, new or with new features: {names}",
                built.len()
            );
        }
        return Ok(log);
    }
    let mut lines: Vec<&str> = log.lines().filter(|line| !is_noise(line)).collect();
    lines.dedup();
    say!("{}", shortened(&lines, SHOWN_LINES));
    bail!("FAILED {name}. {hint}\nAll output: {}", path.display())
}

/// The first error explains the others, and the last lines sum up. So what is
/// too long loses its middle.
fn shortened(lines: &[&str], limit: usize) -> String {
    if lines.len() <= limit {
        return lines.join("\n");
    }
    let (start, end) = (&lines[..limit / 2], &lines[lines.len() - limit / 2..]);
    let hidden = lines.len() - start.len() - end.len();
    format!(
        "{}\n[{hidden} lines left out]\n{}",
        start.join("\n"),
        end.join("\n")
    )
}

pub fn read(mut command: Command) -> Result<String> {
    let output = command.stderr(Stdio::inherit()).output()?;
    if !output.status.success() {
        bail!("{command:?} failed");
    }
    Ok(String::from_utf8(output.stdout)?.trim_end().to_owned())
}

pub fn git(args: &[&str]) -> Result<String> {
    let mut command = Command::new("git");
    command.args(args).current_dir(root());
    read(command)
}

fn built_dependency(line: &str) -> Option<&str> {
    let mut words = line.split_whitespace();
    let is_built = matches!(words.next(), Some("Compiling" | "Checking"));
    // Only crates of this workspace have a path after their version.
    words
        .next()
        .filter(|_| is_built && !line.trim_end().ends_with(')'))
}

fn is_noise(line: &str) -> bool {
    let word = line.split_whitespace().next().unwrap_or_default();
    let cargo = line.starts_with(' ')
        && matches!(
            word,
            "Blocking"
                | "Checking"
                | "Compiling"
                | "Downloaded"
                | "Downloading"
                | "Finished"
                | "Running"
        );
    let tests = line.starts_with("running ")
        || line.starts_with("test result: ok")
        || (word.starts_with('.') && word.chars().all(|c| c == '.'));
    cargo || tests
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_output_keeps_its_start_and_its_end() {
        assert_eq!(shortened(&["1", "2"], 2), "1\n2");
        assert_eq!(
            shortened(&["1", "2", "3", "4"], 2),
            "1\n[2 lines left out]\n4"
        );
    }
}
