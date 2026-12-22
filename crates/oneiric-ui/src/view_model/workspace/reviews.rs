//! The selected thread and its reviews (ADR 0024): the Changes panel's
//! Review button and what it sends, the reviews in the subagents pane, a
//! review's way back to its parent. The daemon decides whether a review can start; the button only
//! says beforehand what it would refuse.

use oneiric_protocol::git::{WireGitRunState, WireGitStatus};
use oneiric_protocol::{ThreadId, WireCommand, WireWorktreeStatus};

use super::sidebar::works_alone;
use super::submissions::Pending;
use super::{RightPanel, Selection, ThreadRow, WorkspaceModel, runs_turn};
use crate::view_model::SubmissionId;
use crate::view_model::reviews::{self, ReviewButton, ReviewRow};

/// What the Review button does, and why it waits.
const REVIEW_TOOLTIP: &str =
    "A new agent reads these changes with fresh eyes and sends what it finds to this thread";
const TURN_RUNNING: &str = "You can start a review once Claude has finished here";
const GIT_RUNNING: &str = "You can start a review once git has finished";
const WORKTREE_NOT_READY: &str = "You can start a review once the worktree is ready";
const NOTHING_TO_REVIEW: &str = "No changes to review";
const STARTING: &str = "Starting a review…";

impl WorkspaceModel {
    /// The reviews of thread `parent`, archived ones too.
    pub(super) fn reviews_of(&self, parent: ThreadId) -> impl Iterator<Item = &ThreadRow> {
        self.threads
            .iter()
            .filter(move |thread| reviews::of(thread).is_some_and(|(of, ..)| of == parent))
    }

    /// The thread the selected one is a review of.
    pub(super) fn review_parent(&self) -> Option<ThreadId> {
        reviews::of(self.selected_row()?).map(|(parent, ..)| parent)
    }

    /// Where a review's back button leads: its parent, and what that is
    /// called. `None` unless a review is selected.
    pub fn back_to_parent(&self) -> Option<(ThreadId, String)> {
        let parent = self.thread(self.review_parent()?)?;
        Some((parent.id, format!("Back to {}", parent.title)))
    }

    /// What the sidebar shows as selected: a review has no row there, so
    /// its parent's stands for it, unless it works for an archived one.
    pub(super) fn sidebar_selection(&self) -> Selection {
        let parent = self.review_parent();
        let own_row = self
            .selected_row()
            .zip(parent.and_then(|parent| self.thread(parent)))
            .is_some_and(|(review, parent)| works_alone(review, parent));
        parent
            .filter(|_| !own_row)
            .map_or(self.selection, Selection::Thread)
    }

    /// Bring the subagents pane's reviews, and whether the Changes tab
    /// stages, up to date with the rows of the thread they show. An
    /// archived review is in the archive instead.
    pub(super) fn sync_reviews(&mut self) {
        let shown = self.subagents.thread_id();
        let mut rows: Vec<ReviewRow> = shown
            .into_iter()
            .flat_map(|parent| self.reviews_of(parent))
            .filter(|review| !review.archived)
            .filter_map(|review| ReviewRow::new(review, self.now_ms))
            .collect();
        // In the order they started; a row that changes keeps its place.
        rows.sort_by_key(|review| (review.created_at_ms, review.thread_id.get()));
        self.subagents.set_reviews(rows);
        let read_only = self
            .changes
            .thread_id()
            .and_then(|id| self.thread(id))
            .is_some_and(|thread| reviews::of(thread).is_some());
        self.changes.set_read_only(read_only);
    }

    /// The Changes panel's Review button. `None` where a review cannot
    /// apply: no project, no repository, or a review's own thread.
    pub fn review_button(&self) -> Option<ReviewButton> {
        let thread = self.selected_row()?;
        thread.project_id?;
        let repository = matches!(self.git_status(), Some(WireGitStatus::Repository(_)));
        if !repository || reviews::of(thread).is_some() || self.in_archive(thread.id) {
            return None;
        }
        let git_runs = thread
            .git
            .as_ref()
            .is_some_and(|run| run.outcome == WireGitRunState::Running);
        let worktree_ready = thread
            .worktree
            .as_ref()
            .is_none_or(|worktree| matches!(worktree.status, WireWorktreeStatus::Ready { .. }));
        let waits = if self.submissions.reviewing(thread.id) {
            Some(STARTING)
        } else if runs_turn(thread.status) {
            Some(TURN_RUNNING)
        } else if git_runs {
            Some(GIT_RUNNING)
        } else if !worktree_ready {
            Some(WORKTREE_NOT_READY)
        } else if self.changes.count() == Some(0) {
            Some(NOTHING_TO_REVIEW)
        } else {
            None
        };
        Some(ReviewButton {
            enabled: waits.is_none(),
            tooltip: waits.unwrap_or(REVIEW_TOOLTIP),
        })
    }

    /// The command that starts a review of the source the Changes panel
    /// shows; `None` while the button waits, or with no connection.
    pub fn submit_review(&mut self) -> Option<(SubmissionId, WireCommand)> {
        self.review_button().filter(|button| button.enabled)?;
        let thread_id = self.selected_thread()?;
        let command = WireCommand::StartReview {
            thread_id,
            source: self.changes.source().clone(),
            model: None,
        };
        self.submit(Pending::Review { thread_id }, command)
    }

    /// The review of `parent` asked for has started: the pane the button
    /// is in shows it among the subagents, if the user is still there.
    pub(super) fn show_started_review(&mut self, parent: ThreadId) {
        if self.selected_thread() == Some(parent) && self.shows_panel(RightPanel::Review) {
            self.subagents.back();
            self.toggle_panel(RightPanel::Subagents);
        }
    }
}

#[cfg(test)]
mod tests {
    use oneiric_protocol::git::{WireChangesSource, WireGitAction, WireGitRun};
    use oneiric_protocol::{
        ProjectId, WireApproval, WireChildRole, WireMessageOrigin, WireParent, WireQueuedMessage,
        WireRequestKind, WireReviewState, WireThread, WireThreadStatus,
    };

    use super::*;
    use crate::view_model::changes::fixture_status;
    use crate::view_model::pull_request_panel::Followed;
    use crate::view_model::subagents::{PaneRow, TaskRowState, fixture_tasks};
    use crate::view_model::{CommandOutcome, RowStatus, SidebarEntry, Target, Tone};

    const NOW: u64 = 1_000_000_000;
    const PARENT: ThreadId = ThreadId::new(4);
    const REVIEW: ThreadId = ThreadId::new(9);

    /// Thread 4 of project 1, idle, with changes, shown.
    fn parent_with_changes() -> WorkspaceModel {
        let mut model = WorkspaceModel::fixture_with_projects();
        model.set_now(NOW);
        model.select_thread(PARENT);
        model.follow_selected();
        model.changes_mut().set(PARENT, fixture_status());
        model.subagents_mut().tasks(PARENT, 1, fixture_tasks(NOW));
        model
    }

    fn parent_row() -> WireThread {
        WireThread {
            thread_id: PARENT,
            project_id: Some(ProjectId::new(1)),
            title: "Add export".into(),
            created_at_ms: NOW - 3_600_000,
            ..WireThread::default()
        }
    }

    fn review_row(review: WireReviewState, status: WireThreadStatus) -> WireThread {
        WireThread {
            thread_id: REVIEW,
            project_id: Some(ProjectId::new(1)),
            title: "Review: Add export".into(),
            created_at_ms: NOW - 40_000,
            status,
            parent: Some(Box::new(WireParent {
                thread_id: PARENT,
                role: WireChildRole::Review {
                    source: WireChangesSource::Base {
                        branch: "main".into(),
                    },
                    review,
                },
            })),
            ..WireThread::default()
        }
    }

    fn asks(kind: WireRequestKind) -> WireThread {
        WireThread {
            approvals: vec![WireApproval {
                request_id: "r1".into(),
                tool: "Bash".into(),
                subject: "cargo test".into(),
                description: None,
                tool_call: None,
                kind,
                always: None,
                asked_by: None,
                requested_at_ms: NOW,
            }],
            ..review_row(WireReviewState::Running, WireThreadStatus::NeedsApproval)
        }
    }

    fn row_status(model: &WorkspaceModel, id: ThreadId) -> Option<RowStatus> {
        model.entries().iter().find_map(|entry| match entry {
            SidebarEntry::Thread { id: at, status, .. } if *at == id => status.clone(),
            _ => None,
        })
    }

    fn in_sidebar(model: &WorkspaceModel, id: ThreadId) -> bool {
        model
            .entries()
            .iter()
            .any(|entry| matches!(entry, SidebarEntry::Thread { id: at, .. } if *at == id))
    }

    /// The pane's rows as `section: titles`.
    fn sections(model: &WorkspaceModel) -> Vec<(String, Vec<String>)> {
        let mut sections: Vec<(String, Vec<String>)> = Vec::new();
        for row in model.subagents().rows(NOW) {
            let title = match row {
                PaneRow::Section { title, count } => {
                    sections.push((format!("{title} {count}"), Vec::new()));
                    continue;
                }
                PaneRow::Task(task) => task.title,
                PaneRow::Review(review) => review.title,
            };
            sections.last_mut().unwrap().1.push(title);
        }
        sections
    }

    #[test]
    fn a_review_is_of_the_source_the_changes_panel_shows_and_starts_once() {
        let mut model = parent_with_changes();
        assert!(model.review_button().unwrap().enabled);
        let base = WireChangesSource::Base {
            branch: "main".into(),
        };
        model.changes_mut().choose_source(base.clone());
        let (id, command) = model.submit_review().unwrap();
        assert_eq!(
            command,
            WireCommand::StartReview {
                thread_id: PARENT,
                source: base,
                model: None,
            }
        );
        // Until the daemon has replied, there is no second one.
        let waits = model.review_button().unwrap();
        assert_eq!((waits.enabled, waits.tooltip), (false, STARTING));
        assert_eq!(model.submit_review(), None);

        // A refusal shows where every refusal does, and the pane stays.
        let refused = CommandOutcome::Rejected("There is nothing to review.".into());
        model.command_outcome(id, refused, "");
        assert_eq!(
            model.banner().unwrap().detail,
            "There is nothing to review."
        );
        assert!(model.review_button().unwrap().enabled);
        assert!(model.shows_panel(RightPanel::Review));
    }

    /// Once it has started, the pane shows it among the subagents, unless
    /// the user has gone elsewhere.
    #[test]
    fn a_started_review_shows_among_the_subagents() {
        let mut model = parent_with_changes();
        let (id, _) = model.submit_review().unwrap();
        model.command_outcome(id, CommandOutcome::Created(REVIEW), "");
        assert!(model.shows_panel(RightPanel::Subagents));
        assert_eq!(model.selected_thread(), Some(PARENT));

        let mut model = parent_with_changes();
        let (id, _) = model.submit_review().unwrap();
        model.select_thread(ThreadId::new(1));
        model.command_outcome(id, CommandOutcome::Created(REVIEW), "");
        assert!(model.shows_panel(RightPanel::Review));
    }

    #[test]
    fn the_review_button_says_why_it_waits() {
        let tooltip = |change: &dyn Fn(&mut WireThread)| {
            let mut model = parent_with_changes();
            let mut row = parent_row();
            change(&mut row);
            model.upsert_thread(&row);
            let button = model.review_button().unwrap();
            assert_eq!(model.submit_review().is_some(), button.enabled);
            button.tooltip
        };
        assert_eq!(tooltip(&|_| {}), REVIEW_TOOLTIP);
        for status in [
            WireThreadStatus::Running,
            WireThreadStatus::NeedsApproval,
            WireThreadStatus::WaitingForUsageLimit { resets_at_ms: None },
        ] {
            assert_eq!(tooltip(&|row| row.status = status), TURN_RUNNING);
        }
        let git = |outcome: WireGitRunState| {
            tooltip(&|row| {
                row.git = Some(Box::new(WireGitRun {
                    action: WireGitAction::Push,
                    started_at_ms: NOW,
                    steps: Vec::new(),
                    outcome: outcome.clone(),
                }));
            })
        };
        assert_eq!(git(WireGitRunState::Running), GIT_RUNNING);
        assert_eq!(git(WireGitRunState::Succeeded), REVIEW_TOOLTIP);
        let worktree = tooltip(&|row| {
            row.worktree = Some(Box::new(oneiric_protocol::WireWorktree {
                branch: "b".into(),
                status: WireWorktreeStatus::Creating,
                setup_failure: None,
                setup: None,
            }));
        });
        assert_eq!(worktree, WORKTREE_NOT_READY);

        // Nothing changed.
        let mut model = parent_with_changes();
        let WireGitStatus::Repository(mut repo) = fixture_status() else {
            unreachable!()
        };
        repo.files.clear();
        model
            .changes_mut()
            .set(PARENT, WireGitStatus::Repository(repo));
        assert_eq!(model.review_button().unwrap().tooltip, NOTHING_TO_REVIEW);
    }

    #[test]
    fn a_review_is_not_offered_where_it_cannot_apply() {
        // No repository, or not known to be one.
        let mut model = parent_with_changes();
        model
            .changes_mut()
            .set(PARENT, WireGitStatus::NotARepository);
        assert_eq!(model.review_button(), None);
        // No project.
        model.select_thread(ThreadId::new(3));
        model.follow_selected();
        model.changes_mut().set(ThreadId::new(3), fixture_status());
        assert_eq!(model.review_button(), None);
        // A review.
        model.upsert_thread(&review_row(
            WireReviewState::Reported,
            WireThreadStatus::Idle,
        ));
        model.select_thread(REVIEW);
        model.follow_selected();
        model.changes_mut().set(REVIEW, fixture_status());
        assert_eq!(model.review_button(), None);
    }

    /// A review's folder is its parent's: it lists the changes, but stages
    /// nothing and runs no git.
    #[test]
    fn a_review_stages_nothing_and_has_no_git_foot() {
        let mut model = parent_with_changes();
        model.upsert_thread(&review_row(
            WireReviewState::Reported,
            WireThreadStatus::Idle,
        ));
        assert!(model.git_bar().is_some());
        assert!(model.changes().stage_all().is_some());

        model.select_thread(REVIEW);
        model.follow_selected();
        model.changes_mut().set(REVIEW, fixture_status());
        assert_eq!(model.git_bar(), None);
        assert_eq!(model.changes().stage_all(), None);
        assert_eq!(model.changes().toggle_file("package.json"), None);
        let rows = model.changes().rows();
        assert!(!rows.is_empty());
        for row in rows {
            use crate::view_model::changes::ChangeRow;
            match row {
                ChangeRow::Section { checked, .. } => assert_eq!(checked, None),
                ChangeRow::File(file) => assert_eq!(file.checked, None),
                _ => {}
            }
        }

        // The parent stages as before.
        model.select_thread(PARENT);
        model.follow_selected();
        model.changes_mut().set(PARENT, fixture_status());
        assert!(model.changes().stage_all().is_some());
    }

    #[test]
    fn a_threads_reviews_are_rows_of_its_pane_and_not_of_the_sidebar() {
        let mut model = parent_with_changes();
        assert_eq!(model.subagents().badge().as_deref(), Some("2"));
        model.upsert_thread(&review_row(
            WireReviewState::Running,
            WireThreadStatus::Running,
        ));
        assert!(!in_sidebar(&model, REVIEW));
        assert_eq!(model.subagents().badge().as_deref(), Some("3"));
        assert_eq!(model.subagents().count_label().as_deref(), Some("6"));
        let shown = sections(&model);
        assert_eq!(shown[0].0, "Running 3");
        assert_eq!(shown[0].1.last().unwrap(), "Review: Add export");

        // Its end moves it, by when it started.
        model.upsert_thread(&review_row(
            WireReviewState::Reported,
            WireThreadStatus::Idle,
        ));
        assert_eq!(model.subagents().badge().as_deref(), Some("2"));
        let shown = sections(&model);
        assert_eq!(shown[1].0, "Finished 4");
        assert_eq!(
            shown[1].1[..2],
            ["Audit routes/admin", "Review: Add export"]
        );
        // Search still finds it, and another thread's pane has none of it.
        assert!(model.palette_threads().iter().any(|t| t.id == REVIEW));
        model.select_thread(ThreadId::new(1));
        model.follow_selected();
        assert_eq!(model.subagents().count(), 0);
    }

    #[test]
    fn a_reviews_row_says_how_it_stands_and_what_it_reads() {
        let stands = |thread: &WireThread| {
            let mut model = parent_with_changes();
            model.upsert_thread(thread);
            let row = model.subagents().rows(NOW).into_iter().find_map(|row| {
                let PaneRow::Review(review) = row else {
                    return None;
                };
                Some(review)
            });
            let row = row.unwrap();
            assert_eq!(row.meta[1], ("Since main".into(), None));
            (row.meta[0].clone(), row.state, row.running)
        };
        let idle = |review| stands(&review_row(review, WireThreadStatus::Idle));
        assert_eq!(
            stands(&review_row(
                WireReviewState::Running,
                WireThreadStatus::Running
            )),
            (
                ("Running".into(), Some(Tone::Accent)),
                TaskRowState::Running,
                true
            )
        );
        assert_eq!(
            stands(&asks(WireRequestKind::Tool)),
            (
                ("Needs approval".into(), Some(Tone::Warning)),
                TaskRowState::Waiting,
                true
            )
        );
        assert_eq!(
            stands(&review_row(
                WireReviewState::Running,
                WireThreadStatus::WaitingForUsageLimit { resets_at_ms: None }
            )),
            (
                ("Waiting for limit".into(), Some(Tone::Warning)),
                TaskRowState::Waiting,
                true
            )
        );
        assert_eq!(
            idle(WireReviewState::Reported),
            (
                ("Findings sent".into(), Some(Tone::Success)),
                TaskRowState::Done,
                false
            )
        );
        assert_eq!(
            idle(WireReviewState::Failed {
                message: "It ended without findings.".into()
            }),
            (
                ("Failed".into(), Some(Tone::Error)),
                TaskRowState::Failed,
                false
            )
        );
        assert_eq!(
            idle(WireReviewState::Stopped { by_user: true }),
            (("Stopped".into(), None), TaskRowState::Stopped, false)
        );
        assert_eq!(
            idle(WireReviewState::UsageLimited {
                resets_at_ms: Some(NOW + 65 * 60_000)
            }),
            (
                ("Limited · 1h 5m".into(), Some(Tone::Warning)),
                TaskRowState::Waiting,
                false
            )
        );
        // One that has reported and was written to again runs again.
        let again = review_row(WireReviewState::Reported, WireThreadStatus::Running);
        assert_eq!(stands(&again).0.0, "Running");
    }

    /// A review that waits for the user says so on its parent's row, over
    /// what the parent does, but not over what the parent itself needs.
    #[test]
    fn the_parents_row_says_when_a_review_needs_the_user() {
        let mut model = parent_with_changes();
        model.upsert_thread(&WireThread {
            status: WireThreadStatus::Running,
            ..parent_row()
        });
        model.upsert_thread(&asks(WireRequestKind::Tool));
        let warning = |label: &str| {
            Some(RowStatus {
                label: label.into(),
                tone: Tone::Warning,
            })
        };
        assert_eq!(row_status(&model, PARENT), warning("Review needs approval"));
        model.upsert_thread(&asks(WireRequestKind::Question {
            questions: Vec::new(),
        }));
        assert_eq!(row_status(&model, PARENT), warning("Review needs answer"));
        model.upsert_thread(&WireThread {
            status: WireThreadStatus::NeedsApproval,
            ..parent_row()
        });
        assert_eq!(row_status(&model, PARENT), warning("Needs approval"));
        // Answered: the parent's row is its own again.
        model.upsert_thread(&parent_row());
        model.upsert_thread(&review_row(
            WireReviewState::Running,
            WireThreadStatus::Running,
        ));
        assert_eq!(row_status(&model, PARENT), None);
    }

    /// The archive is the one place an archived review can be taken out
    /// of, so it has a row there.
    #[test]
    fn an_archived_review_is_in_the_archive() {
        let mut model = parent_with_changes();
        model.upsert_thread(&WireThread {
            archived_at_ms: Some(5),
            ..review_row(WireReviewState::Reported, WireThreadStatus::Idle)
        });
        assert_eq!(model.subagents().count(), 5);
        assert!(!in_sidebar(&model, REVIEW));
        model.toggle_archived();
        assert!(in_sidebar(&model, REVIEW));
        model.open_thread(REVIEW);
        assert_eq!(model.selected_thread(), Some(REVIEW));
    }

    /// Archiving a thread leaves its review running. It would be out of
    /// sight in the archive, waiting for an answer nobody knows it needs:
    /// while it is at work it has a row of its own, selected when it is
    /// shown. Done, it is found through its parent again.
    #[test]
    fn a_review_at_work_for_an_archived_thread_has_its_own_row() {
        let mut model = parent_with_changes();
        model.upsert_thread(&asks(WireRequestKind::Tool));
        assert!(!in_sidebar(&model, REVIEW));
        model.upsert_thread(&WireThread {
            archived_at_ms: Some(NOW),
            ..parent_row()
        });
        assert!(!in_sidebar(&model, PARENT));
        assert_eq!(
            row_status(&model, REVIEW).unwrap().label,
            "Needs approval",
            "the row speaks for itself"
        );
        model.select_thread(REVIEW);
        let selected = |model: &WorkspaceModel| {
            model.entries().iter().any(|entry| {
                matches!(
                    entry,
                    SidebarEntry::Thread {
                        id: REVIEW,
                        selected: true,
                        ..
                    }
                )
            })
        };
        assert!(selected(&model));

        model.upsert_thread(&review_row(
            WireReviewState::Reported,
            WireThreadStatus::Idle,
        ));
        assert!(!in_sidebar(&model, REVIEW));
    }

    /// A review works in its parent's folder, whose pull requests are not
    /// its own to merge: their panel gives way to the changes there, and is
    /// back with the parent.
    #[test]
    fn a_review_shows_no_pull_requests() {
        let mut model = parent_with_changes();
        model.upsert_thread(&parent_row());
        model.upsert_thread(&review_row(
            WireReviewState::Reported,
            WireThreadStatus::Idle,
        ));
        model.toggle_panel(RightPanel::PullRequests);
        assert!(model.offers_pull_requests());
        let followed = model.follow_pull_requests().unwrap();
        assert_eq!(followed.thread_id, Some(PARENT));

        model.select_thread(REVIEW);
        model.follow_selected();
        assert!(!model.offers_pull_requests());
        assert_eq!(model.right_panel(), RightPanel::Review);
        assert!(model.shows_panel(RightPanel::Review));
        assert_eq!(model.follow_pull_requests(), Some(Followed::default()));
        model.toggle_panel(RightPanel::Review);
        assert!(!model.right_panel_open(), "its button hides what it shows");
        model.toggle_right_panel();

        model.select_thread(PARENT);
        model.follow_selected();
        assert!(model.shows_panel(RightPanel::PullRequests));
        assert_eq!(model.follow_pull_requests(), Some(followed));
    }

    /// In a review the sidebar shows its parent as where the user is, a
    /// button leads back, and a review that goes leaves them there.
    #[test]
    fn a_review_leads_back_to_its_parent() {
        let mut model = parent_with_changes();
        model.upsert_thread(&parent_row());
        assert_eq!(model.back_to_parent(), None);
        model.upsert_thread(&review_row(
            WireReviewState::Reported,
            WireThreadStatus::Idle,
        ));
        model.select_thread(REVIEW);
        assert_eq!(
            model.back_to_parent(),
            Some((PARENT, "Back to Add export".into()))
        );
        let selected: Vec<ThreadId> = model
            .entries()
            .iter()
            .filter_map(|entry| match entry {
                SidebarEntry::Thread {
                    id, selected: true, ..
                } => Some(*id),
                _ => None,
            })
            .collect();
        assert_eq!(selected, [PARENT]);
        // F2 and Del still act on the review.
        assert_eq!(model.selected_target(), Some(Target::Thread(REVIEW)));

        model.remove_thread(REVIEW);
        assert_eq!(model.selected_thread(), Some(PARENT));
    }

    #[test]
    fn queued_findings_can_be_sent_now_or_removed_but_not_edited() {
        let mut model = parent_with_changes();
        let queued = |message_id, origin| WireQueuedMessage {
            message_id,
            text: "text".into(),
            origin,
            sending: false,
        };
        let from_review = WireMessageOrigin::Review {
            thread_id: REVIEW,
            title: "Review: Add export".into(),
        };
        model.upsert_thread(&WireThread {
            queue: vec![queued(1, from_review), queued(2, WireMessageOrigin::User)],
            ..parent_row()
        });
        assert_eq!(model.submit_edit_queued(1, ""), None);
        assert!(model.submit_edit_queued(2, "").is_some());
        assert!(model.submit_send_queued_now(1).is_some());
        assert!(model.submit_remove_queued(1).is_some());
    }
}
