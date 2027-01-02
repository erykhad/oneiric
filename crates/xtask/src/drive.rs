//! `cargo xtask drive`: uses the real app as a script says, one command a line:
//!
//! ```text
//! expect <selector>         fails unless a matching element is visible
//! screenshot <name>         saves target/xtask/<name>.png; the next run deletes it
//! restart                   ends the app, and starts it with what it has saved
//! click <selector>          also `click <selector> right` and `count=2`
//! type <text>               into what has the focus
//! key secondary-s enter     `secondary` is Ctrl, and Cmd on macOS
//! scroll <selector> 0 -200
//! drag <selector> <selector>
//! resize 800 600
//! wait 500                  milliseconds
//! ```
//!
//! A selector is `id:save`, `label:"Save as"` or `role:button`, or some of them
//! together. A label is what a screen reader says, which is not always the text
//! on the screen; `.aria_label(..)` sets it.
//!
//! Each script begins as a new user does: `ONEIRIC_DATA_DIR` names an empty
//! folder, where the app must save everything when that variable is set.
//!
//! All but the first three go to `gpui_kit::driver` in the app, which has more
//! commands (<https://gpui-kit.com/docs/driver/>) and answers in JSON.

use crate::shell::{WORKSPACE, cargo, output_dir, root, step};
use anyhow::{Context as _, Result, bail};
use std::{
    fs::{self, File},
    io::{BufRead as _, BufReader, Write as _},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, RecvTimeoutError},
    time::Duration,
};

const REPLY_TIMEOUT: Duration = Duration::from_secs(30);

pub fn run_all() -> Result<()> {
    prepare()?;
    let mut scripts = fs::read_dir(root().join("crates/oneiric/drive"))?
        .map(|entry| Ok(entry?.path()))
        .collect::<Result<Vec<_>>>()?;
    scripts.sort();
    let mut failed = Vec::new();
    for script in &scripts {
        if let Err(error) = perform(script) {
            say!("{error:#}");
            failed.push(name(script));
        }
    }
    if !failed.is_empty() {
        bail!("FAILED drive: {}", failed.join(" "));
    }
    Ok(())
}

pub fn run(script: &Path) -> Result<()> {
    prepare()?;
    perform(script)
}

/// Without the images and the log of earlier runs, which would pass for new ones.
fn prepare() -> Result<()> {
    build()?;
    for entry in fs::read_dir(output_dir()?)? {
        let path = entry?.path();
        if path.extension().is_some_and(|extension| extension == "png") {
            fs::remove_file(path)?;
        }
    }
    File::create(log_path()?)?;
    Ok(())
}

fn name(script: &Path) -> String {
    script
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

pub fn start_for_user() -> Result<()> {
    build()?;
    let status = Command::new(app_path()).spawn()?.wait()?;
    if !status.success() {
        bail!("the app ended with {status}");
    }
    Ok(())
}

fn build() -> Result<()> {
    step(
        "build",
        cargo(&[&["build"], &WORKSPACE[..], &["--bin", "oneiric"]].concat()),
        "Fix the code.",
    )?;
    Ok(())
}

fn app_path() -> PathBuf {
    let exe = format!("oneiric{}", std::env::consts::EXE_SUFFIX);
    root().join("target").join("debug").join(exe)
}

fn perform(script: &Path) -> Result<()> {
    let text = fs::read_to_string(script)
        .with_context(|| format!("could not read {}", script.display()))?;
    say!("# {}", name(script));
    let data = data_dir()?;
    if data.exists() {
        fs::remove_dir_all(&data)?;
    }
    fs::create_dir_all(&data)?;
    writeln!(
        File::options().append(true).open(log_path()?)?,
        "# {}",
        name(script)
    )?;
    let mut app = App::start()?;
    let mut failures = 0;
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let outcome = app.perform(line)?;
        say!("{line}\n    {outcome}");
        failures += usize::from(outcome.starts_with("FAILED"));
    }
    app.quit()?;
    if failures > 0 {
        bail!(
            "FAILED {failures} lines. The app's log: {} (0x887A002D is in it after every start and means nothing)",
            log_path()?.display()
        );
    }
    Ok(())
}

fn log_path() -> Result<PathBuf> {
    Ok(output_dir()?.join("app.log"))
}

fn data_dir() -> Result<PathBuf> {
    Ok(output_dir()?.join("data"))
}

struct App {
    process: Child,
    replies: Receiver<String>,
}

impl App {
    fn start() -> Result<Self> {
        let mut process = Command::new(app_path())
            .env("GPUI_KIT_DRIVER", "stdin")
            .env("GPUI_KIT_DRIVER_SIZE", "1200x800")
            .env("ONEIRIC_DATA_DIR", data_dir()?)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(File::options().append(true).open(log_path()?)?)
            .spawn()?;
        let stdout = process.stdout.take().context("the app has no output")?;
        let (sender, replies) = mpsc::channel();
        #[expect(
            clippy::disallowed_methods,
            reason = "reading a pipe blocks, and xtask has no executor"
        )]
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        Ok(Self { process, replies })
    }

    fn perform(&mut self, line: &str) -> Result<String> {
        if let Some(selector) = line.strip_prefix("expect ") {
            let reply = self.send(&format!("find {selector}"))?;
            let found = reply.contains("\"ok\":true") && reply.contains("\"visible\":true");
            return Ok(if found {
                "ok".to_owned()
            } else {
                let buttons = self.send("find role:button")?;
                format!("FAILED {reply}\n    the buttons are: {buttons}")
            });
        }
        if line == "restart" {
            self.quit()?;
            *self = Self::start()?;
            return Ok("ok".to_owned());
        }
        let line = match line.strip_prefix("screenshot ") {
            Some(name) => {
                let path = output_dir()?.join(format!("{name}.png"));
                format!(
                    "screenshot \"{}\"",
                    path.display().to_string().replace('\\', "/")
                )
            }
            None => line.to_owned(),
        };
        let reply = self.send(&line)?;
        Ok(if reply.contains("\"ok\":true") {
            reply
        } else {
            format!("FAILED {reply}")
        })
    }

    fn quit(&mut self) -> Result<()> {
        self.send("quit")?;
        // Its output closes when it has ended.
        match self.replies.recv_timeout(REPLY_TIMEOUT) {
            Err(RecvTimeoutError::Disconnected) => Ok(()),
            _ => bail!("FAILED `quit`: the app did not end. Its log: target/xtask/app.log"),
        }
    }

    fn send(&mut self, line: &str) -> Result<String> {
        let stdin = self
            .process
            .stdin
            .as_mut()
            .context("the app has no input")?;
        writeln!(stdin, "{line}")?;
        self.replies.recv_timeout(REPLY_TIMEOUT).with_context(|| {
            format!("FAILED `{line}`: the app gave no answer. Its log: target/xtask/app.log")
        })
    }
}

impl Drop for App {
    fn drop(&mut self) {
        // It may have ended by itself, which is as good.
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}
