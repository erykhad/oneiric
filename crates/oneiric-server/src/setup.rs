//! A new worktree's setup script (ADR 0018): the user's `git.setupScript`
//! setting, read when the worktree has been made and its
//! `.worktreeinclude` files copied in, run there by the platform's shell
//! through `oneiric-process` ([`Script`]), in a process tree, for at most
//! [`SETUP_LIMIT`], with the end of what it prints kept for the thread.
//!
//! It is stopped, the whole tree, when its thread is deleted (the
//! removal cancels it, then waits for the worktree's lock) and when the
//! daemon stops (the setup then failed, so the thread can go on).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use oneiric_core::{Command, SetupFailure, ThreadId};
use oneiric_engine::EffectContext;
use oneiric_process::{Script, ScriptEnd};
use oneiric_settings::Loaded;
use tokio::sync::watch;

/// The longest a setup script runs before it is stopped.
pub(crate) const SETUP_LIMIT: Duration = Duration::from_secs(15 * 60);

/// How much of what a setup script prints its failure keeps: the end.
const KEEP_OUTPUT: usize = 8 * 1024;

/// The environment variable that tells a setup script where the
/// project's own folder is (to copy more from it, say).
pub(crate) const ROOT_PATH_VAR: &str = "ONEIRIC_ROOT_PATH";

/// What stops a thread's setup script once its thread is deleted.
#[derive(Clone, Default)]
pub(crate) struct Cancels(Arc<Mutex<HashMap<ThreadId, Arc<AtomicBool>>>>);

impl Cancels {
    /// Thread `thread_id`'s cancel flag, for a worktree being made now.
    pub(crate) fn register(&self, thread_id: ThreadId) -> Arc<AtomicBool> {
        let flag = Arc::new(AtomicBool::new(false));
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(thread_id, Arc::clone(&flag));
        flag
    }

    /// Stop thread `thread_id`'s setup, if its worktree is being made or
    /// set up: it is deleted.
    pub(crate) fn cancel(&self, thread_id: ThreadId) {
        if let Some(flag) = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&thread_id)
        {
            flag.store(true, Ordering::SeqCst);
        }
    }

    /// Forget `flag`, thread `thread_id`'s, once its worktree effect ends.
    pub(crate) fn forget(&self, thread_id: ThreadId, flag: &Arc<AtomicBool>) {
        let mut flags = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if flags
            .get(&thread_id)
            .is_some_and(|known| Arc::ptr_eq(known, flag))
        {
            flags.remove(&thread_id);
        }
    }
}

/// The setup script the settings give now, if any (blank is none).
pub(crate) fn script(settings: &watch::Receiver<Loaded>) -> Option<String> {
    settings
        .borrow()
        .settings
        .git
        .setup_script
        .as_deref()
        .map(str::trim)
        .filter(|script| !script.is_empty())
        .map(str::to_owned)
}

/// Run `script` in thread `thread_id`'s worktree at `path` (of the
/// project at `root`), having reported it started, and return the
/// command that ends it; `None` if the thread was deleted meanwhile
/// (`cancelled`), so there is nothing to report to.
pub(crate) async fn run(
    thread_id: ThreadId,
    script: String,
    path: PathBuf,
    root: PathBuf,
    cancelled: Arc<AtomicBool>,
    ctx: &EffectContext,
) -> Option<Command> {
    let started = Command::StartWorktreeSetup {
        thread_id,
        path: path.to_string_lossy().into_owned(),
        script: script.clone(),
    };
    if let Err(err) = ctx.report(started).await {
        tracing::warn!(%thread_id, %err, "could not record a setup script starting");
        return None;
    }
    let flag = Arc::clone(&cancelled);
    let running = tokio::task::spawn_blocking(move || {
        Script::new(script, path)
            .env(ROOT_PATH_VAR, root)
            .limit(SETUP_LIMIT)
            .keep(KEEP_OUTPUT)
            .run(&flag)
    });
    tokio::pin!(running);
    let mut stopping = false;
    let ran = tokio::select! {
        ran = &mut running => ran,
        () = ctx.stopping() => {
            stopping = true;
            cancelled.store(true, Ordering::SeqCst);
            running.await
        }
    };
    let failure = match ran {
        Ok(Ok(ran)) => match ran.end {
            ScriptEnd::Exited(Some(0)) => None,
            ScriptEnd::Cancelled if !stopping => return None,
            end => Some(SetupFailure {
                message: failed(end),
                output: ran.output,
            }),
        },
        Ok(Err(err)) => Some(SetupFailure {
            message: format!("The setup script could not start: {err}"),
            output: String::new(),
        }),
        Err(panicked) => Some(SetupFailure {
            message: format!("Running the setup script failed: {panicked}"),
            output: String::new(),
        }),
    };
    if let Some(failure) = &failure {
        tracing::info!(%thread_id, message = %failure.message, "a setup script failed");
    }
    Some(Command::EndWorktreeSetup { thread_id, failure })
}

/// Why a script that ended so failed, for people.
fn failed(end: ScriptEnd) -> String {
    match end {
        ScriptEnd::Exited(Some(code)) => format!("The setup script exited with code {code}."),
        ScriptEnd::Exited(None) => "The setup script was ended by a signal.".into(),
        ScriptEnd::TimedOut => format!(
            "The setup script ran longer than {} minutes and was stopped.",
            SETUP_LIMIT.as_secs() / 60
        ),
        ScriptEnd::Cancelled => "The daemon stopped before the setup script finished.".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_says_how_the_script_ended() {
        assert_eq!(
            failed(ScriptEnd::Exited(Some(2))),
            "The setup script exited with code 2."
        );
        assert_eq!(
            failed(ScriptEnd::TimedOut),
            "The setup script ran longer than 15 minutes and was stopped."
        );
    }

    #[test]
    fn a_cancel_reaches_only_the_threads_current_setup() {
        let cancels = Cancels::default();
        let old = cancels.register(ThreadId::new(1));
        let new = cancels.register(ThreadId::new(1));
        cancels.forget(ThreadId::new(1), &old);
        cancels.cancel(ThreadId::new(1));
        assert!(new.load(Ordering::SeqCst));
        assert!(!old.load(Ordering::SeqCst));
        cancels.forget(ThreadId::new(1), &new);
        cancels.cancel(ThreadId::new(2));
    }
}
