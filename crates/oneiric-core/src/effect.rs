//! What a decision asks the world to do: [`Effect`]s. They are data here;
//! the engine commits them with the decision's events (the outbox) and
//! runs them after the commit, and whatever they find out comes back as a
//! [`Command`], decided like any other.

use crate::{
    ApprovalDecision, Command, GitAction, IssueRef, PermissionMode, ProjectRoot, StartFrom,
    ThreadId, TurnPoint, UserMessage, WorkingFolder, WorktreeStart,
};

/// A side effect a decision asks for, committed with its events so it
/// exists if and only if they do, and run after the commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Run the thread's turn number `turn` on its provider, starting with
    /// `message`, whose attachments the executor reads. If the thread's provider process is running, the executor
    /// hands it the message and this effect ends at once; if not, it
    /// starts one in `folder` (resuming the provider session `resume`, if
    /// any) and this effect owns it, reporting what it does (for this
    /// turn and the next ones it is handed) until it stops: idle for a
    /// while, exited, or the daemon stopping. Whether a process runs is
    /// the executor's to know, not the log's, so one effect covers both.
    /// A process it starts waits out a plan's usage limit and goes on
    /// (Claude's own wait) as `auto_resume`, the thread's choice, says, or
    /// as the user's setting says when it is `None`, and starts in
    /// `permission_mode`, the thread's own, or the setting's when `None`.
    /// The turn runs on `model`, the thread's own (a running process is
    /// switched to it first), or the setting's when `None`, thinking as
    /// hard as `effort` says, or as the provider does by itself.
    RunTurn {
        thread_id: ThreadId,
        turn: u64,
        message: UserMessage,
        folder: WorkingFolder,
        resume: Option<String>,
        auto_resume: Option<bool>,
        permission_mode: Option<PermissionMode>,
        model: Option<String>,
        effort: Option<String>,
    },
    /// Reopen provider session `session` in `folder` to go on with the
    /// thread's turn number `turn`, which a provider process was running
    /// (waiting for a usage limit) when it ended with the daemon: the
    /// provider re-runs the interrupted turn by itself, and this effect
    /// owns the new process as [`Effect::RunTurn`] does. If a process
    /// already runs for the thread (asked twice), it changes nothing.
    ResumeTurn {
        thread_id: ThreadId,
        turn: u64,
        folder: WorkingFolder,
        session: String,
        auto_resume: Option<bool>,
        permission_mode: Option<PermissionMode>,
        model: Option<String>,
        effort: Option<String>,
    },
    /// Tell the thread's provider process, if one runs, that the thread's
    /// choice of auto-resume is now `auto_resume` (`None`: the user's
    /// setting). Turned off while a turn waits for a usage limit, the
    /// turn stops waiting and ends usage-limited.
    ApplyAutoResume {
        thread_id: ThreadId,
        auto_resume: Option<bool>,
    },
    /// Switch the thread's provider process, if one runs, to permission
    /// mode `mode`, the thread's own from now on.
    ApplyPermissionMode {
        thread_id: ThreadId,
        mode: PermissionMode,
    },
    /// Read `issue` of the repository at `repo`, which the thread starts
    /// from, and report what goes before its first message with
    /// [`Command::SeedFirstMessage`] (ADR 0022).
    ReadIssue {
        thread_id: ThreadId,
        repo: ProjectRoot,
        issue: IssueRef,
    },
    /// Interrupt the thread's turn number `turn`: the executor hands the
    /// request to the effect that owns the thread's provider process, and
    /// this one ends at once. The turn then ends as the provider reports
    /// it (interrupted). If no process runs for the thread, nothing can be
    /// running the turn: it ends interrupted.
    StopTurn { thread_id: ThreadId, turn: u64 },
    /// Stop the thread's task `task_id` alone: its turn, its queue and its
    /// other tasks go on. The executor hands it to the effect that owns
    /// the thread's provider process, and the task ends as the provider
    /// reports it. With no process running, no task is either.
    StopTask {
        thread_id: ThreadId,
        task_id: String,
    },
    /// Give the thread's provider process the user's answer to its
    /// approval `request_id`, asked during turn `turn`. The executor routes
    /// it to the process that asked (as it routes a later turn's
    /// message), which has held the request since; if that process is
    /// gone, so is the request, and there is nothing to answer.
    AnswerApproval {
        thread_id: ThreadId,
        turn: u64,
        request_id: String,
        decision: ApprovalDecision,
    },
    /// Stop the thread's provider process, if one runs, without reporting
    /// anything more: the thread was deleted. The executor hands it to
    /// the effect that owns the process, which closes it.
    EndRun { thread_id: ThreadId },
    /// Make a git worktree of the repository at `repo` for the thread on
    /// the branch `branch`, starting `from` (ADR 0022): a new branch from
    /// the current commit, or from the default branch fetched from
    /// `origin`; or the existing branch, or a pull request's head fetched
    /// from `origin`, checked out. Then copy into it the files its
    /// `.worktreeinclude` names. The executor chooses where it goes
    /// (outside the repository), reports it made with
    /// [`Command::StartWorktreeCopy`], with the issue as a first message
    /// when `from` asks for one, and ready with
    /// [`Command::RecordWorktree`], or why it could not with
    /// [`Command::FailWorktree`] (ADR 0014). With a `setup_script`, it
    /// reports [`Command::StartWorktreeSetup`] instead of
    /// `RecordWorktree`, runs the script there, and reports
    /// [`Command::EndWorktreeSetup`] (ADR 0021). A retry `start`s at the
    /// step that failed, reporting from there on; a retried script's start
    /// is not reported, as the retry recorded it.
    CreateWorktree {
        thread_id: ThreadId,
        repo: ProjectRoot,
        branch: String,
        from: StartFrom,
        setup_script: Option<String>,
        start: WorktreeStart,
    },
    /// Remove the deleted thread's worktree of the repository at `repo`,
    /// uncommitted changes and all, and its branch `branch` if the thread
    /// made it (`None`: it checked out one that was there before it,
    /// which stays): at `path`,
    /// where it was recorded, or, when it never was (still being made, or
    /// failed, perhaps half made), where the executor made it, once making
    /// it has ended. The executor removes nothing outside its worktrees
    /// folder, deletes the branch only if the worktree was made, and
    /// reports nothing: a removal that fails is logged, and the thread is
    /// deleted all the same (ADR 0014).
    RemoveWorktree {
        thread_id: ThreadId,
        repo: ProjectRoot,
        path: Option<String>,
        branch: Option<String>,
    },
    /// Run git action `action` in `folder` (ADR 0017): move the changes to
    /// the new branch `new_branch` first, if given; commit what is staged
    /// (every tracked change when nothing is)
    /// with `message`, or one a small model drafts; push; or pull. The
    /// executor reports each step done with [`Command::RecordGitStep`]
    /// and the end with [`Command::EndGitAction`].
    RunGitAction {
        thread_id: ThreadId,
        folder: WorkingFolder,
        action: GitAction,
        message: Option<String>,
        new_branch: Option<String>,
    },
    /// Snapshot `folder`'s working tree as the thread's turn `turn` begins
    /// or ends (ADR 0018), for what the turn changed. It reports nothing:
    /// a snapshot that fails only leaves that turn without its changes.
    SnapshotTurn {
        thread_id: ThreadId,
        turn: u64,
        folder: WorkingFolder,
        point: TurnPoint,
    },
    /// Delete a deleted thread's turn snapshots from the repository at
    /// `repo` (ADR 0018). It reports nothing.
    DropSnapshots {
        thread_id: ThreadId,
        repo: ProjectRoot,
    },
}

impl Effect {
    /// The command that records this effect ending without its result:
    /// the daemon stopped (or died) while it ran, or it could not run at
    /// all. The engine decides it for every effect a previous run left
    /// unfinished, so what happens next (giving up, or asking for the
    /// effect again) is a decision, not a blind retry.
    pub fn interrupted(&self) -> Command {
        match self {
            // The process it owned (whichever turn it was running by then)
            // is gone, so the thread's running turn ends with it. It is
            // not run again: the next message reopens the session.
            Self::RunTurn { thread_id, .. } | Self::ResumeTurn { thread_id, .. } => {
                Command::EndInterruptedTurn {
                    thread_id: *thread_id,
                }
            }
            // The process it was for went with the daemon, as above, and
            // its own effect's interruption decides what comes next.
            Self::ApplyAutoResume { thread_id, .. }
            | Self::ApplyPermissionMode { thread_id, .. } => Command::EndInterruptedTurn {
                thread_id: *thread_id,
            },
            // Not read again: the agent can read it by its number.
            Self::ReadIssue {
                thread_id, issue, ..
            } => Command::SeedFirstMessage {
                thread_id: *thread_id,
                text: issue.named(),
            },
            // The daemon stopped before the request reached the process,
            // so the process went with it, as above, and a task with it.
            Self::StopTurn { thread_id, .. } | Self::StopTask { thread_id, .. } => {
                Command::EndInterruptedTurn {
                    thread_id: *thread_id,
                }
            }
            // The process went with the daemon; the thread is gone, so
            // this is refused and changes nothing.
            Self::EndRun { thread_id } => Command::EndInterruptedTurn {
                thread_id: *thread_id,
            },
            // An answer that never reached the provider leaves it waiting
            // for one: after a restart the process is gone anyway, and if
            // the executor failed to deliver it, the turn cannot go on.
            Self::AnswerApproval { thread_id, .. } => Command::EndInterruptedTurn {
                thread_id: *thread_id,
            },
            // It may have been made in part; it is not made again blindly,
            // and the thread says what happened. Stopped while its setup
            // script ran, the worktree is there and the setup failed
            // (ADR 0021).
            Self::CreateWorktree { thread_id, .. } => Command::FailWorktree {
                thread_id: *thread_id,
                message: "The daemon stopped before the worktree was ready.".into(),
            },
            // It may be left half removed; the engine logs the effect, so
            // what is left can be found. It is not asked for again: an
            // executor that cannot run it reports it interrupted too, and
            // would be asked forever. The thread is gone, so this is
            // refused and changes nothing, as for `EndRun`.
            Self::RemoveWorktree { thread_id, .. } => Command::EndInterruptedTurn {
                thread_id: *thread_id,
            },
            // It may have stopped at any step; git keeps what was done
            // (a commit, a push), which the next status read shows. It is
            // not run again: the user decides.
            Self::RunGitAction { thread_id, .. } => Command::EndGitAction {
                thread_id: *thread_id,
                failure: Some("The daemon stopped before the git action finished.".into()),
            },
            // A missing snapshot only leaves a turn without its changes,
            // and the refs of a deleted thread stay until deleted by hand:
            // neither is worth running again, and nothing else changes.
            Self::SnapshotTurn { thread_id, .. } | Self::DropSnapshots { thread_id, .. } => {
                Command::NoteSnapshotMissed {
                    thread_id: *thread_id,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A snapshot the daemon stopped before is not taken again: its
    /// interruption changes nothing.
    #[test]
    fn an_interrupted_snapshot_changes_nothing() {
        let snapshot = Effect::SnapshotTurn {
            thread_id: ThreadId::new(2),
            turn: 1,
            folder: WorkingFolder::Home,
            point: TurnPoint::End,
        };
        assert_eq!(
            snapshot.interrupted(),
            Command::NoteSnapshotMissed {
                thread_id: ThreadId::new(2)
            }
        );
    }

    #[test]
    fn an_interrupted_turn_ends_the_threads_running_turn() {
        let run = Effect::RunTurn {
            effort: None,
            model: None,
            thread_id: ThreadId::new(2),
            turn: 1,
            message: "hi".into(),
            folder: WorkingFolder::Home,
            resume: None,
            auto_resume: None,
            permission_mode: None,
        };
        assert_eq!(
            run.interrupted(),
            Command::EndInterruptedTurn {
                thread_id: ThreadId::new(2),
            }
        );
        let stop = Effect::StopTurn {
            thread_id: ThreadId::new(2),
            turn: 1,
        };
        assert_eq!(stop.interrupted(), run.interrupted());
        let stop_task = Effect::StopTask {
            thread_id: ThreadId::new(2),
            task_id: "k1".into(),
        };
        assert_eq!(stop_task.interrupted(), run.interrupted());
        let end = Effect::EndRun {
            thread_id: ThreadId::new(2),
        };
        assert_eq!(end.interrupted(), run.interrupted());
        let resume = Effect::ResumeTurn {
            effort: None,
            model: None,
            thread_id: ThreadId::new(2),
            turn: 1,
            folder: WorkingFolder::Home,
            session: "s".into(),
            auto_resume: None,
            permission_mode: None,
        };
        assert_eq!(resume.interrupted(), run.interrupted());
        let apply = Effect::ApplyAutoResume {
            thread_id: ThreadId::new(2),
            auto_resume: Some(false),
        };
        assert_eq!(apply.interrupted(), run.interrupted());
    }

    #[test]
    fn an_answer_that_never_arrived_ends_the_turn_waiting_for_it() {
        let answer = Effect::AnswerApproval {
            thread_id: ThreadId::new(2),
            turn: 1,
            request_id: "r".into(),
            decision: ApprovalDecision::Allow,
        };
        assert_eq!(
            answer.interrupted(),
            Command::EndInterruptedTurn {
                thread_id: ThreadId::new(2),
            }
        );
    }
}
