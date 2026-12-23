//! Starting the app again in the version an update made current.
//!
//! The daemon replaces itself (ADR 0030); the app only notices. While an
//! update it was told of is under way, it looks at the install's version
//! pointer each time its connection changes. Once that names another version
//! than the one this program runs from, the update has gone through: it has
//! the launcher start that version's app, with this one's arguments (but for
//! a link it was opened with), and quits. After a rollback the pointer names this version still, so the
//! window stays and says why.

use std::ffi::OsString;
use std::io;
use std::path::Path;
use std::rc::Rc;

use oneiric_install::Installed;
use oneiric_process::Spawn;

use crate::link::OPEN_FLAG;

/// What starts the version that is current in the install root it is given.
type Start = Rc<dyn Fn(&Path) -> io::Result<()>>;

/// How the app starts itself again.
#[derive(Clone)]
pub struct Relaunch {
    /// The install this program belongs to; none for a development build,
    /// which is never replaced.
    installed: Option<Installed>,
    start: Start,
}

impl Relaunch {
    /// The running program, through its install's launcher.
    pub fn of_this_app() -> Self {
        Self::with(Installed::running(), |root| {
            Spawn::gui(oneiric_install::updater::launcher(root))
                .args(own_args(std::env::args_os().skip(1).collect()))
                .current_dir(root)
                .start()
                .map(|launcher| {
                    launcher.detach();
                })
        })
    }

    /// The program in `installed`, started again by `start`, which is given
    /// the install root.
    pub fn with(
        installed: Option<Installed>,
        start: impl Fn(&Path) -> io::Result<()> + 'static,
    ) -> Self {
        Self {
            installed,
            start: Rc::new(start),
        }
    }

    /// Start the version that is current now, if it is not this program's:
    /// whether it did, and this one is to quit. `prepare` runs just before;
    /// if it fails, nothing is started.
    pub fn into_current_version(
        &self,
        prepare: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<bool> {
        let Some(installed) = &self.installed else {
            return Ok(false);
        };
        match installed.current_version() {
            Some(current) if current != installed.version => {
                tracing::info!(from = installed.version, to = current, "starting again");
                prepare()?;
                (self.start)(&installed.root).map(|()| true)
            }
            _ => Ok(false),
        }
    }
}

/// What of `args`, this program's, the next one is started with. Not the
/// link this one was opened with: it would hand it to this one, which still
/// runs, and end.
fn own_args(args: Vec<OsString>) -> Vec<OsString> {
    if args.first().is_some_and(|flag| flag == OPEN_FLAG) {
        return Vec::new();
    }
    args
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    /// One opened from a notification would else hand its link to the app
    /// that is about to quit, and no app would be left.
    #[test]
    fn the_link_it_was_opened_with_is_not_followed_again() {
        let args = |args: &[&str]| args.iter().map(OsString::from).collect::<Vec<_>>();
        let link = args(&[OPEN_FLAG, "oneiric://127.0.0.1:7878/thread/42"]);
        assert_eq!(own_args(link), args(&[]));
        let daemon = args(&["--daemon", "ws://127.0.0.1:1/ws"]);
        assert_eq!(own_args(daemon.clone()), daemon);
    }

    #[test]
    fn it_starts_again_only_once_another_version_is_current() {
        let dir = tempfile::tempdir().unwrap();
        let pointer = dir.path().join(oneiric_install::POINTER_FILE);
        let started = Rc::new(Cell::new(0));
        let relaunch = Relaunch::with(
            Some(Installed {
                root: dir.path().to_owned(),
                version: "0.1.0".into(),
            }),
            {
                let started = started.clone();
                move |_| {
                    started.set(started.get() + 1);
                    Ok(())
                }
            },
        );
        let too_early = || panic!("prepared");
        let unchanged = relaunch.into_current_version(too_early);
        assert!(!unchanged.unwrap(), "no pointer");
        std::fs::write(&pointer, r#"{"current":"0.1.0"}"#).unwrap();
        assert!(!relaunch.into_current_version(too_early).unwrap());
        std::fs::write(&pointer, r#"{"current":"0.2.0"}"#).unwrap();
        let failed = relaunch.into_current_version(|| Err(io::Error::other("disk full")));
        assert_eq!(failed.unwrap_err().to_string(), "disk full");
        assert_eq!(started.get(), 0);
        assert!(relaunch.into_current_version(|| Ok(())).unwrap());
        assert_eq!(started.get(), 1);

        let development = Relaunch::with(None, |_| panic!("started"));
        assert!(!development.into_current_version(too_early).unwrap());
    }
}
