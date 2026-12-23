//! Keeping the settings current while the daemon runs.
//!
//! The daemon watches the directory that holds the file, not the file:
//! the file may not exist yet, and editors often save by writing a new
//! file and renaming it over the old one. An editor's save arrives as
//! several events; they are taken as one change.
//!
//! A settings file that is a symbolic link (into a dotfiles repository,
//! say) is followed: the folder of the file it links to is watched too, and
//! again whenever the link is pointed elsewhere.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, Weak, mpsc};
use std::time::Duration;

use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::watch;

use crate::{Loaded, Problem, SettingsWriter, load, real_file};

/// How long the file must be quiet before a change is read.
const SETTLE: Duration = Duration::from_millis(100);

/// The settings file, read now and again whenever it changes.
pub struct Watched {
    current: watch::Receiver<Loaded>,
    writer: SettingsWriter,
    /// Watching stops when this is dropped.
    _watcher: Option<Arc<Mutex<Followed>>>,
}

impl Watched {
    /// Read the file at `path` and watch it for changes. If it cannot be
    /// watched, the settings are read once and the reason is reported as a
    /// [`Problem::NotWatched`].
    pub fn start(path: PathBuf) -> Self {
        let (tx, current) = watch::channel(load(&path));
        let tx = Arc::new(tx);
        let writer = SettingsWriter::new(path.clone(), Arc::clone(&tx));
        let watcher = match watch_file(path, Arc::clone(&tx), writer.lock()) {
            Ok(watcher) => Some(watcher),
            Err(err) => {
                tx.send_modify(|loaded| loaded.problems.push(Problem::NotWatched(err)));
                None
            }
        };
        Self {
            current,
            writer,
            _watcher: watcher,
        }
    }

    /// The settings and problems as of the last change.
    pub fn current(&self) -> Loaded {
        self.current.borrow().clone()
    }

    /// A receiver that sees each change, starting from the current state.
    pub fn subscribe(&self) -> watch::Receiver<Loaded> {
        self.current.clone()
    }

    /// What changes settings in the file for clients.
    pub fn writer(&self) -> SettingsWriter {
        self.writer.clone()
    }
}

/// What the settings are once the file has changed and reads as `fresh`. A
/// file that cannot be used at all keeps the settings it had (at start,
/// the defaults); otherwise the file is taken as it now is. Either way the
/// version is the file's, and a file that is not watched stays reported.
pub fn reload(previous: &Loaded, fresh: Loaded) -> Loaded {
    let unusable = fresh
        .problems
        .iter()
        .any(|problem| matches!(problem, Problem::Unreadable(_) | Problem::Syntax(_)));
    let mut next = if unusable {
        Loaded {
            settings: previous.settings.clone(),
            set_in_file: previous.set_in_file.clone(),
            projects: previous.projects.clone(),
            problems: fresh
                .problems
                .into_iter()
                .map(|problem| Problem::KeptLastGood(Box::new(problem)))
                .collect(),
            ..fresh
        }
    } else {
        fresh
    };
    next.problems.extend(
        previous
            .problems
            .iter()
            .filter(|problem| matches!(problem, Problem::NotWatched(_)))
            .cloned(),
    );
    next
}

/// What is being watched: the folders, and the file names in them that
/// are the settings file (its own, and that of the file it links to).
struct Followed {
    watcher: RecommendedWatcher,
    dirs: Vec<PathBuf>,
    names: Arc<Mutex<Vec<OsString>>>,
}

impl Followed {
    /// Watch the settings file at `path` and, if it is a link, the file it
    /// now links to, and nothing else: a folder only an earlier target
    /// needed is no longer watched.
    fn include_settings(&mut self, path: &Path) -> Result<(), String> {
        let mut files = vec![path.to_owned()];
        if let Ok(target) = real_file(path)
            && target != path
        {
            files.push(target);
        }
        let mut wanted = Vec::new();
        for file in &files {
            let dir = match file.parent() {
                Some(dir) if !dir.as_os_str().is_empty() => dir.to_owned(),
                _ => PathBuf::from("."),
            };
            let name = file
                .file_name()
                .ok_or_else(|| format!("{} names no file", file.display()))?
                .to_owned();
            wanted.push((dir, name));
        }
        *self.names.lock().unwrap_or_else(PoisonError::into_inner) =
            wanted.iter().map(|(_, name)| name.clone()).collect();
        for dir in std::mem::take(&mut self.dirs) {
            if wanted.iter().any(|(wanted, _)| *wanted == dir) {
                self.dirs.push(dir);
            } else {
                let _ = self.watcher.unwatch(&dir);
            }
        }
        // Only the settings file's own folder must be watched. A link may
        // point into a folder that does not exist yet; repointing or fixing
        // the link changes the own folder, and then the target is tried again.
        for (index, (dir, _)) in wanted.into_iter().enumerate() {
            if self.dirs.contains(&dir) {
                continue;
            }
            match self.watcher.watch(&dir, RecursiveMode::NonRecursive) {
                Ok(()) => self.dirs.push(dir),
                Err(err) if index == 0 => {
                    return Err(format!("cannot watch {}: {err}", dir.display()));
                }
                Err(_) => {}
            }
        }
        Ok(())
    }
}

fn watch_file(
    path: PathBuf,
    tx: Arc<watch::Sender<Loaded>>,
    lock: Arc<Mutex<()>>,
) -> Result<Arc<Mutex<Followed>>, String> {
    let names: Arc<Mutex<Vec<OsString>>> = Arc::default();
    let names_in_events = Arc::clone(&names);
    let (events_tx, events) = mpsc::channel::<()>();
    let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        let names = names_in_events
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        // An error (such as lost events) may hide a change: read again.
        let ours = event.map_or(true, |event| {
            event.paths.iter().any(|changed| {
                changed
                    .file_name()
                    .is_some_and(|name| names.iter().any(|ours| ours == name))
            })
        });
        if ours {
            let _ = events_tx.send(());
        }
    })
    .map_err(|err| format!("cannot watch {}: {err}", path.display()))?;
    let mut followed = Followed {
        watcher,
        dirs: Vec::new(),
        names,
    };
    followed.include_settings(&path)?;
    let followed = Arc::new(Mutex::new(followed));
    // Only `Watched` owns the watcher: once it is dropped, the watcher and
    // the sender in its callback go, and the thread's `recv` ends.
    let in_thread = Arc::downgrade(&followed);
    std::thread::Builder::new()
        .name("settings-watch".into())
        .spawn(move || follow(&path, &events, &tx, &lock, &in_thread))
        .map_err(|err| format!("cannot start watching: {err}"))?;
    Ok(followed)
}

/// Read the file again after each burst of events, until the watcher is
/// dropped. It reads and publishes under the writer's `lock`, so a read
/// taken before a write is never published after it.
fn follow(
    path: &Path,
    events: &mpsc::Receiver<()>,
    tx: &watch::Sender<Loaded>,
    lock: &Mutex<()>,
    followed: &Weak<Mutex<Followed>>,
) {
    while events.recv().is_ok() {
        while events.recv_timeout(SETTLE).is_ok() {}
        // The link may point elsewhere now. If its new folder cannot be
        // watched, the link's own folder still is.
        let Some(followed) = followed.upgrade() else {
            return;
        };
        let _ = followed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .include_settings(path);
        drop(followed);
        let _no_write_meanwhile = lock.lock().unwrap_or_else(PoisonError::into_inner);
        publish(tx, load_retrying(path));
    }
}

/// How often, and how far apart, a file that cannot be read is read again
/// before that is reported: another program (an editor saving, a virus
/// scanner) may hold it for a moment.
const READ_TRIES: u32 = 3;
const READ_RETRY: Duration = Duration::from_millis(50);

fn load_retrying(path: &Path) -> Loaded {
    let mut loaded = load(path);
    for _ in 1..READ_TRIES {
        if !loaded
            .problems
            .iter()
            .any(|problem| matches!(problem, Problem::Unreadable(_)))
        {
            break;
        }
        std::thread::sleep(READ_RETRY);
        loaded = load(path);
    }
    loaded
}

/// Tell watchers the file now reads as `fresh`, if that changes what they
/// see.
pub(crate) fn publish(tx: &watch::Sender<Loaded>, fresh: Loaded) {
    tx.send_if_modified(|current| {
        let next = reload(current, fresh);
        let changed = *current != next;
        *current = next;
        changed
    });
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use oneiric_protocol::settings::{LogLevel, Settings};

    use super::*;
    use crate::{FILE_NAME, parse};

    fn debug() -> Settings {
        let mut settings = Settings::default();
        settings.log.level = LogLevel::Debug;
        settings
    }

    #[test]
    fn a_file_that_cannot_be_used_keeps_the_last_good_settings() {
        let good = parse(
            r#"{ "log": { "level": "debug" },
                 "projects": { "/p": { "git": { "setupScript": "pnpm i" } } } }"#,
        );
        let broken = reload(&good, parse(r#"{ "log": "#));
        assert_eq!(broken.settings, debug());
        assert_eq!(broken.projects, good.projects);
        assert_eq!(broken.set_in_file, ["log.level"]);
        let [problem @ Problem::KeptLastGood(inner)] = &broken.problems[..] else {
            panic!("{:?}", broken.problems);
        };
        assert!(matches!(**inner, Problem::Syntax(_)));
        // Says what the daemon does: not "using every default".
        let said = problem.to_string();
        assert!(said.contains("keeping the settings it last had"), "{said}");
        assert!(!said.contains("every default"), "{said}");

        let unreadable = Loaded {
            problems: vec![Problem::Unreadable("denied".into())],
            ..Loaded::default()
        };
        assert_eq!(reload(&good, unreadable).settings, debug());
    }

    #[test]
    fn a_bad_value_drops_only_itself_on_reload() {
        let good = parse(r#"{ "log": { "level": "debug" } }"#);
        let next = reload(&good, parse(r#"{ "log": { "level": "loud" } }"#));
        assert_eq!(next.settings, Settings::default());
        assert!(matches!(&next.problems[..], [Problem::Invalid { .. }]));
    }

    #[test]
    fn a_fixed_or_removed_file_is_taken_as_it_is() {
        let good = parse(r#"{ "log": { "level": "debug" } }"#);
        let emptied = reload(&good, parse("{}"));
        assert_eq!(emptied.settings, Settings::default());
        assert_eq!(emptied.problems, []);
        assert_eq!(emptied.version, parse("{}").version);
        assert_eq!(reload(&good, Loaded::default()), Loaded::default());
    }

    /// Wait until the watched settings satisfy `done`.
    fn wait_for(watched: &Watched, done: impl Fn(&Loaded) -> bool) -> Loaded {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let current = watched.current();
            if done(&current) {
                return current;
            }
            assert!(Instant::now() < deadline, "never reached: {current:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn changes_to_the_file_are_picked_up() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        let watched = Watched::start(path.clone());
        assert_eq!(watched.current(), Loaded::default());

        // Created.
        std::fs::write(&path, r#"{ "log": { "level": "debug" } }"#).unwrap();
        wait_for(&watched, |loaded| loaded.settings == debug());

        // Broken: the last good settings stay, with the problem.
        std::fs::write(&path, r#"{ "log": "#).unwrap();
        let broken = wait_for(&watched, |loaded| !loaded.problems.is_empty());
        assert_eq!(broken.settings, debug());

        // Replaced by renaming another file over it, as editors save.
        let staged = dir.path().join("settings.json.tmp");
        std::fs::write(&staged, r#"{ "log": { "level": "trace" } }"#).unwrap();
        std::fs::rename(&staged, &path).unwrap();
        wait_for(&watched, |loaded| {
            loaded.settings.log.level == LogLevel::Trace && loaded.problems.is_empty()
        });

        // Deleted: every default.
        std::fs::remove_file(&path).unwrap();
        wait_for(&watched, |loaded| *loaded == Loaded::default());
    }

    #[test]
    fn edits_to_the_file_a_link_names_are_picked_up() {
        let dir = tempfile::tempdir().unwrap();
        let dotfiles = dir.path().join("dotfiles");
        std::fs::create_dir_all(&dotfiles).unwrap();
        let target = dotfiles.join("oneiric.json");
        std::fs::write(&target, "{}").unwrap();
        let link = dir.path().join(FILE_NAME);
        if !crate::write::tests::symlink(&target, &link) {
            return;
        }
        let watched = Watched::start(link);
        std::fs::write(&target, r#"{ "log": { "level": "debug" } }"#).unwrap();
        wait_for(&watched, |loaded| loaded.settings == debug());
    }

    #[test]
    fn a_repointed_link_stops_watching_the_old_target() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("old");
        let new = dir.path().join("new");
        for folder in [&old, &new] {
            std::fs::create_dir_all(folder).unwrap();
            std::fs::write(folder.join("a.json"), "{}").unwrap();
        }
        let link = dir.path().join(FILE_NAME);
        if !crate::write::tests::symlink(&old.join("a.json"), &link) {
            return;
        }
        let watched = Watched::start(link.clone());
        std::fs::remove_file(&link).unwrap();
        assert!(crate::write::tests::symlink(&new.join("b.json"), &link));
        std::fs::write(new.join("b.json"), r#"{ "log": { "level": "debug" } }"#).unwrap();
        wait_for(&watched, |loaded| loaded.settings == debug());
        let followed = watched._watcher.as_ref().unwrap();
        let followed = followed.lock().unwrap();
        assert_eq!(followed.dirs, [dir.path().to_owned(), new]);
        let names = followed.names.lock().unwrap().clone();
        assert_eq!(names, [OsString::from(FILE_NAME), OsString::from("b.json")]);
    }

    #[test]
    fn a_link_into_a_missing_folder_is_still_watched() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join(FILE_NAME);
        let missing = dir.path().join("missing").join("a.json");
        if !crate::write::tests::symlink(&missing, &link) {
            return;
        }
        let watched = Watched::start(link.clone());
        assert!(
            !watched
                .current()
                .problems
                .iter()
                .any(|problem| matches!(problem, Problem::NotWatched(_))),
            "{:?}",
            watched.current().problems
        );
        // Fixing the link is noticed.
        let real = dir.path().join("real.json");
        std::fs::write(&real, r#"{ "log": { "level": "debug" } }"#).unwrap();
        std::fs::remove_file(&link).unwrap();
        assert!(crate::write::tests::symlink(&real, &link));
        wait_for(&watched, |loaded| loaded.settings == debug());
    }

    #[test]
    fn dropping_it_stops_watching() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        let watched = Watched::start(path.clone());
        let followed = Arc::downgrade(watched._watcher.as_ref().unwrap());
        // A change in flight while it goes away.
        std::fs::write(&path, "{}").unwrap();
        drop(watched);
        let deadline = Instant::now() + Duration::from_secs(10);
        while followed.upgrade().is_some() {
            assert!(Instant::now() < deadline, "the watcher outlived `Watched`");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn other_files_in_the_directory_are_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        std::fs::write(&path, r#"{ "log": { "level": "debug" } }"#).unwrap();
        let watched = Watched::start(path);
        let mut changes = watched.subscribe();
        changes.mark_unchanged();
        std::fs::write(dir.path().join("keymap.json"), "{").unwrap();
        std::thread::sleep(SETTLE * 5);
        assert!(!changes.has_changed().unwrap());
        assert_eq!(watched.current().settings, debug());
    }

    #[test]
    fn a_directory_that_does_not_exist_is_read_once_and_reported() {
        let dir = tempfile::tempdir().unwrap();
        let watched = Watched::start(dir.path().join("missing").join(FILE_NAME));
        let current = watched.current();
        assert_eq!(current.settings, Settings::default());
        assert!(
            matches!(&current.problems[..], [Problem::NotWatched(_)]),
            "{:?}",
            current.problems
        );
    }
}
