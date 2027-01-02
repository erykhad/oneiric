use crate::{
    rules,
    shell::{WORKSPACE, cargo, git, output_dir, root, step},
    test,
};
use anyhow::Result;
use std::{
    fs,
    hash::{DefaultHasher, Hash as _, Hasher as _},
};

pub fn all() -> Result<()> {
    step("format", cargo(&["fmt", "--all"]), "Correct the syntax.")?;
    rules::check()?;
    dependencies()?;
    code()?;
    say!("All good. CI also runs `cargo xtask drive` and `check-release`.");
    Ok(())
}

pub fn repository() -> Result<()> {
    step(
        "fmt",
        cargo(&["fmt", "--all", "--check"]),
        "Run `cargo xtask check`, which formats, and commit the result.",
    )?;
    rules::check()?;
    dependencies()
}

fn dependencies() -> Result<()> {
    let files = git(&[
        "ls-files",
        "--cached",
        "--others",
        "--",
        "*Cargo.toml",
        "Cargo.lock",
        "deny.toml",
    ])?;
    let mut hasher = DefaultHasher::new();
    for file in files.lines() {
        (file, fs::read(root().join(file)).ok()).hash(&mut hasher);
    }
    let state = hasher.finish().to_string();
    let passed = output_dir()?.join("deny.passed");
    if fs::read_to_string(&passed).is_ok_and(|last| last == state) {
        say!("ok    deny     unchanged");
        return Ok(());
    }
    step(
        "deny",
        cargo(&[
            "deny",
            "--all-features",
            "check",
            "bans",
            "licenses",
            "sources",
        ]),
        "A dependency is not allowed where it is; deny.toml says why.",
    )?;
    fs::write(passed, state)?;
    Ok(())
}

/// All else is built with the driver and GPUI's test support. This finds code
/// that works only with them.
pub fn release() -> Result<()> {
    step(
        "release",
        cargo(&["check", "--release", "--package", "oneiric"]),
        "The app that users get has no test support. Fix the code.",
    )?;
    Ok(())
}

pub fn code() -> Result<()> {
    step(
        "clippy",
        cargo(&[&["clippy"], &WORKSPACE[..], &["--all-targets"]].concat()),
        "Fix the code. An exception needs #[expect(..., reason = \"...\")].",
    )?;
    test::run(None)
}
