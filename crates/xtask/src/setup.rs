use crate::shell::{cargo, git, output_dir, read, root};
use anyhow::{Context as _, Result, bail};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};

pub fn run() -> Result<()> {
    read(cargo(&["deny", "--version"]))
        .context("If cargo-deny is missing, run `cargo install --locked cargo-deny`")?;
    install_hook()?;
    warm_build()
}

/// Written into the Git folder, which all worktrees share. A hook in the checkout
/// would run whatever a branch of someone else has in it.
fn install_hook() -> Result<()> {
    let hooks = git(&["rev-parse", "--path-format=absolute", "--git-common-dir"])?;
    let hooks = Path::new(&hooks).join("hooks");
    fs::create_dir_all(&hooks)?;
    let path = hooks.join("pre-push");
    fs::write(&path, PRE_PUSH)?;
    #[cfg(unix)]
    fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
    say!("ok    git hook");
    Ok(())
}

const PRE_PUSH: &str = "\
#!/bin/sh
# Written by `cargo xtask setup`. Checks what was committed unchecked.
if ! git diff --quiet HEAD; then
    echo 'Commit or stash your changes first: the check would test them, not what you push.'
    exit 1
fi
cargo xtask check-repository && cargo xtask check-code
";

/// Copies the built dependencies from another checkout: seconds instead of
/// minutes. A target folder that two worktrees share would be quicker still,
/// but then Cargo can take one's code for the other's and pass a broken test
/// (rust-lang/cargo#12516). So nothing of this workspace is copied.
fn warm_build() -> Result<()> {
    let to = root().join("target");
    let copied = to.join("copied");
    if copied.exists() || to.join("xtask/test.log").exists() {
        say!("ok    warm build, as it was");
        return Ok(());
    }
    let Some(checkout) = last_checked()? else {
        say!("ok    no other checkout to copy a build from; the first build takes minutes");
        return Ok(());
    };
    let started = Instant::now();
    let from = checkout.join("target");
    copy(&from, &to, &workspace_crates(&checkout)?)?;
    copy_if_there(&from, &to, "xtask/deny.passed")?;
    fs::write(copied, "")?;
    let seconds = started.elapsed().as_secs_f32();
    say!(
        "ok    warm build {seconds:.1}s, from {}",
        checkout.display()
    );
    Ok(())
}

/// The checkout of this repository whose tests ran last, as its build is the
/// most likely to fit.
fn last_checked() -> Result<Option<PathBuf>> {
    let list = git(&["worktree", "list", "--porcelain"])?;
    let time = |checkout: &PathBuf| {
        fs::metadata(checkout.join("target/xtask/test.log"))
            .and_then(|log| log.modified())
            .ok()
    };
    Ok(list
        .lines()
        .filter_map(|line| line.strip_prefix("worktree "))
        .map(PathBuf::from)
        .filter(|checkout| time(checkout).is_some())
        .max_by_key(time))
}

fn copy_if_there(from: &Path, to: &Path, file: &str) -> Result<()> {
    if from.join(file).exists() {
        fs::create_dir_all(output_dir()?)?;
        fs::copy(from.join(file), to.join(file))?;
    }
    Ok(())
}

/// The crates of both checkouts, as they begin the names of files that Cargo
/// writes. That a crate has the name of its folder is one of the rules.
fn workspace_crates(other: &Path) -> Result<Vec<String>> {
    let mut names = Vec::new();
    for checkout in [other, &root()] {
        for folder in checkout.join("crates").read_dir()? {
            let name = folder?.file_name().to_string_lossy().into_owned();
            let library = name.replace('-', "_");
            names.extend([
                format!("lib{library}*"),
                format!("{library}*"),
                format!("{name}*"),
            ]);
        }
    }
    names.sort();
    names.dedup();
    Ok(names)
}

#[cfg(windows)]
#[expect(clippy::disallowed_methods, reason = "xtask has no UI thread")]
fn copy(from: &Path, to: &Path, without: &[String]) -> Result<()> {
    let status = Command::new("robocopy")
        .args([from, to])
        .args([
            "/E", "/MT:16", "/NFL", "/NDL", "/NJH", "/NJS", "/NP", "/R:1", "/W:1",
        ])
        .args(["/XD", "incremental"])
        .args(without)
        .arg("/XF")
        .args(without)
        .stdout(std::process::Stdio::null())
        .status()?;
    // Robocopy reports a success as 0 to 7.
    match status.code() {
        Some(0..=7) => Ok(()),
        code => bail!("robocopy failed with {code:?}"),
    }
}

#[cfg(not(windows))]
#[expect(clippy::disallowed_methods, reason = "xtask has no UI thread")]
fn copy(from: &Path, to: &Path, without: &[String]) -> Result<()> {
    let status = Command::new("rsync")
        .args(["-a", "--exclude=incremental"])
        .args(without.iter().map(|name| format!("--exclude={name}")))
        .arg(from.join(""))
        .arg(to)
        .status()?;
    if !status.success() {
        bail!("rsync failed with {status}");
    }
    Ok(())
}

pub fn print_source(package: &str) -> Result<()> {
    // `cargo metadata` needs a JSON parser; `cargo tree` prints the version.
    let tree = read(cargo(&[
        "tree",
        "--workspace",
        "--prefix",
        "none",
        "--format",
        "{p}",
    ]))?;
    let version = tree
        .lines()
        .filter_map(|line| line.strip_prefix(package)?.strip_prefix(" v"))
        .filter_map(|rest| rest.split_whitespace().next())
        .next()
        .with_context(|| format!("{package} is not a dependency"))?;
    let home = std::env::var_os("CARGO_HOME").map_or_else(
        || std::env::home_dir().unwrap_or_default().join(".cargo"),
        Into::into,
    );
    for registry in home.join("registry").join("src").read_dir()? {
        let path = registry?.path().join(format!("{package}-{version}"));
        if path.exists() {
            say!("{}", path.display());
            return Ok(());
        }
    }
    bail!("{package} {version} is not downloaded; run `cargo fetch`")
}
