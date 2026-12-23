//! `oneiric-launcher`: what Start-menu shortcuts point at. It sits in the
//! install root, reads `version.json` and starts that version's `oneiric`
//! with the same arguments, then exits. Updates never replace it, so
//! shortcuts never change.

// No console window when started from a shortcut.
#![windows_subsystem = "windows"]

use std::process::ExitCode;

use oneiric_update::layout::{APP, InstallRoot};

fn main() -> ExitCode {
    let root = match std::env::current_exe() {
        Ok(exe) => match exe.parent() {
            Some(dir) => InstallRoot::new(dir),
            None => return ExitCode::from(1),
        },
        Err(_) => return ExitCode::from(1),
    };
    match launch(&root) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            // There is no console; leave the reason where a user or a bug
            // report can find it.
            let _ = std::fs::write(
                root.path().join("launcher-error.log"),
                format!("oneiric-launcher: {err:#}\n"),
            );
            ExitCode::from(1)
        }
    }
}

fn launch(root: &InstallRoot) -> anyhow::Result<()> {
    let target = root.launch_target(APP)?;
    // Opened from a notification, this program may come to the front. Pass
    // that on: the app does so, or hands it to the one that runs. Without it
    // the window at worst stays behind another.
    #[cfg(windows)]
    let _ = winsafe::AllowSetForegroundWindow(None);
    let dir = target.parent().unwrap_or(root.path()).to_owned();
    oneiric_process::Spawn::gui(&target)
        .args(std::env::args_os().skip(1))
        .current_dir(dir)
        .start()?
        .detach();
    Ok(())
}
