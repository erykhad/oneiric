//! When this app tells the user about a thread with one of the system's own
//! notifications, and what it says (ADR 0033).
//!
//! The daemon says what there is to tell, on each thread's row: the
//! requests its agent waits on (`approvals`), and a turn that ended by
//! itself (`ended_turn`). This works out what is new, whether to tell it
//! here (the user's [`NotificationPreferences`], and what they are
//! [`Looking`] at), and when a notification no longer says anything true.
//! A thread has at most one: a newer one takes its place.

use std::collections::{HashMap, HashSet};

use oneiric_protocol::{ThreadId, WireApproval, WireRequestKind, WireThread, WireThreadStatus};
use serde::{Deserialize, Serialize};

use super::preferences::{PreferenceControl, PreferenceGroup, PreferenceRow, row};
use super::workspace::one_line;

/// Which notifications this app shows: client preferences (ADR 0006), as
/// each device has its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NotificationPreferences {
    /// Any at all.
    pub show: bool,
    /// When an agent waits for the user.
    pub needs_you: bool,
    /// When a turn ends by itself.
    pub turn_ends: bool,
    /// Also while one of this app's windows is the active one.
    pub in_front: bool,
    pub sound: bool,
}

impl Default for NotificationPreferences {
    fn default() -> Self {
        Self {
            show: true,
            needs_you: true,
            turn_ends: true,
            in_front: true,
            sound: false,
        }
    }
}

/// The main switch: the others mean nothing while it is off.
pub const SHOW_NOTIFICATIONS: &str = "notifications.show";

impl PreferenceGroup for NotificationPreferences {
    const PREFIX: &'static str = "notifications.";
    const ROWS: &'static [PreferenceRow] = &[
        row(
            SHOW_NOTIFICATIONS,
            "Show notifications",
            if cfg!(target_os = "macos") {
                "As macOS shows them. Its own settings can silence Oneiric too."
            } else {
                "As Windows shows them. Its own settings can silence Oneiric too."
            },
            PreferenceControl::Switch,
        ),
        row(
            "notifications.needsYou",
            "When a thread needs you",
            "Claude asks to use a tool, has a question or a plan, or a worktree’s setup failed.",
            PreferenceControl::Switch,
        ),
        row(
            "notifications.turnEnds",
            "When a turn ends",
            "It finished, failed or met a usage limit; not when you stopped it.",
            PreferenceControl::Switch,
        ),
        row(
            "notifications.inFront",
            "While you’re using Oneiric",
            "For every thread but the one you’re looking at.",
            PreferenceControl::Switch,
        ),
        row(
            "notifications.sound",
            "Play a sound",
            if cfg!(target_os = "macos") {
                "The system’s alert sound, with each notification."
            } else {
                "The one Windows has for notifications. Not in Do Not Disturb."
            },
            PreferenceControl::Switch,
        ),
    ];

    fn applies(&self, key: &str) -> bool {
        self.show || key == SHOW_NOTIFICATIONS
    }
}

/// What the user can see of this app now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Looking {
    /// One of its windows is the active one.
    pub in_front: bool,
    /// The thread shown in the active window.
    pub at: Option<ThreadId>,
}

/// What the workspace knows of a thread and its row does not say.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct About {
    /// Its project's name, if it is in one.
    pub project: Option<String>,
    /// It is in the archive: out of sight, so never told of.
    pub archived: bool,
}

/// A notification to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    pub thread_id: ThreadId,
    pub title: String,
    pub body: String,
}

/// What to do about a thread's notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotificationChange {
    /// Show this one, in place of the thread's last.
    Post(Notification),
    /// Take the thread's back.
    Dismiss(ThreadId),
}

/// Why a thread has a notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reason {
    NeedsYou,
    TurnEnded,
    /// An earlier run of the app told of one of these.
    Earlier,
}

/// What of a thread was told, or was there before there was anyone to tell.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Known {
    /// The last turn whose end was heard of.
    ended: Option<u64>,
    /// That turn ended by itself and nothing follows it yet.
    at_its_end: bool,
    /// The requests its agent waits on.
    requests: Vec<String>,
    /// Setting up its worktree failed, and its messages wait for the user to
    /// say how to go on.
    setup_failed: bool,
    /// Why it has a notification now, if it has one.
    posted: Option<Reason>,
}

/// Every thread's notification, and what was already told.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NotificationsModel {
    threads: HashMap<ThreadId, Known>,
    /// The daemon has sent every thread.
    loaded: bool,
    /// The threads whose notifications an earlier run of the app left, until
    /// the daemon has sent every thread.
    earlier: HashSet<ThreadId>,
}

impl NotificationsModel {
    /// The system still shows the notifications of the threads `ids`, which
    /// an earlier run of the app posted. Each stays while it says something
    /// true, which is known once the daemon has sent the threads.
    pub fn left_by_earlier_run(
        &mut self,
        ids: impl IntoIterator<Item = ThreadId>,
        archived: impl Fn(ThreadId) -> bool,
    ) -> Vec<NotificationChange> {
        self.earlier.extend(ids);
        if self.loaded {
            self.settle_earlier(archived)
        } else {
            Vec::new()
        }
    }

    /// Take over what an earlier run left, or take it back.
    fn settle_earlier(&mut self, archived: impl Fn(ThreadId) -> bool) -> Vec<NotificationChange> {
        let mut changes = Vec::new();
        for id in std::mem::take(&mut self.earlier) {
            match self.threads.get_mut(&id) {
                // One of this run's took its place.
                Some(known) if known.posted.is_some() => {}
                Some(known) => {
                    known.posted = Some(Reason::Earlier);
                    changes.extend(self.keep_if_true(id, archived(id)));
                }
                None => changes.push(NotificationChange::Dismiss(id)),
            }
        }
        changes
    }

    /// The daemon sent every thread. The first time, what they say is old
    /// news. Later it is told as if each had changed, or is new: the
    /// connection was gone meanwhile.
    pub fn show_snapshot(
        &mut self,
        threads: &[WireThread],
        about: impl Fn(ThreadId) -> About,
        looking: Looking,
        preferences: &NotificationPreferences,
    ) -> Vec<NotificationChange> {
        let sent: HashSet<ThreadId> = threads.iter().map(|thread| thread.thread_id).collect();
        let known: Vec<ThreadId> = self.threads.keys().copied().collect();
        let gone = known.into_iter().filter(|id| !sent.contains(id));
        let mut changes: Vec<_> = gone.filter_map(|id| self.remove(id)).collect();
        for thread in threads {
            let id = thread.thread_id;
            if self.loaded {
                changes.extend(self.thread_changed(thread, about(id), looking, preferences));
            } else {
                self.threads.entry(id).or_default().hear(thread);
            }
        }
        self.loaded = true;
        changes.extend(self.settle_earlier(|id| about(id).archived));
        changes
    }

    /// `thread` changed, or is new.
    pub fn thread_changed(
        &mut self,
        thread: &WireThread,
        about: About,
        looking: Looking,
        preferences: &NotificationPreferences,
    ) -> Option<NotificationChange> {
        let id = thread.thread_id;
        let known = self.threads.entry(id).or_default();
        let news = known.hear(thread).filter(|news| {
            let wanted = match news {
                News::Asks(_) | News::SetupFailed => preferences.needs_you,
                News::Ended => preferences.turn_ends,
            };
            let seen = looking.at == Some(id) || (looking.in_front && !preferences.in_front);
            preferences.show && wanted && !seen && !about.archived
        });
        if let Some(news) = news {
            known.posted = Some(news.reason());
            let caption = match news {
                News::Asks(approval) => asks(approval),
                News::SetupFailed => "Its worktree could not be set up".to_owned(),
                News::Ended => ended(thread.status).to_owned(),
            };
            return Some(NotificationChange::Post(Notification {
                thread_id: id,
                title: thread.title.clone(),
                body: match about.project {
                    Some(project) => format!("{caption} · {project}"),
                    None => caption,
                },
            }));
        }
        self.keep_if_true(id, about.archived)
    }

    /// Take thread `id`'s notification back if it no longer says anything
    /// true.
    fn keep_if_true(&mut self, id: ThreadId, archived: bool) -> Option<NotificationChange> {
        let known = self.threads.get(&id)?;
        let holds = match known.posted? {
            Reason::NeedsYou => known.needs_you(),
            Reason::TurnEnded => known.at_its_end,
            Reason::Earlier => known.needs_you() || known.at_its_end,
        };
        if holds && !archived {
            return None;
        }
        self.seen(id)
    }

    /// The user sees thread `id`: it needs no notification.
    pub fn seen(&mut self, id: ThreadId) -> Option<NotificationChange> {
        let posted = self.threads.get_mut(&id)?.posted.take();
        posted.map(|_| NotificationChange::Dismiss(id))
    }

    /// A project changed. Its threads' rows do not when it is archived, but
    /// they go with it: take back the notifications of those that are now
    /// `archived`.
    pub fn project_changed(
        &mut self,
        archived: impl Fn(ThreadId) -> bool,
    ) -> Vec<NotificationChange> {
        let ids: Vec<ThreadId> = self.threads.keys().copied().collect();
        ids.into_iter()
            .filter(|id| archived(*id))
            .filter_map(|id| self.seen(id))
            .collect()
    }

    /// The daemon deleted thread `id`.
    pub fn remove(&mut self, id: ThreadId) -> Option<NotificationChange> {
        let dismissed = self.seen(id);
        self.threads.remove(&id);
        dismissed
    }

    /// Take every notification back: the user turned them off.
    pub fn dismiss_all(&mut self) -> Vec<NotificationChange> {
        let ids: Vec<ThreadId> = self.threads.keys().copied().collect();
        let mut changes: Vec<_> = ids.into_iter().filter_map(|id| self.seen(id)).collect();
        changes.extend(self.earlier.drain().map(NotificationChange::Dismiss));
        changes
    }

    /// Forget every thread: these rows' daemon is gone, and another's ids
    /// say nothing of them.
    pub fn reset(&mut self) -> Vec<NotificationChange> {
        let dismissed = self.dismiss_all();
        self.threads.clear();
        self.loaded = false;
        dismissed
    }
}

/// What a row says that was not heard yet.
enum News<'a> {
    /// The agent waits on this request, the newest.
    Asks(&'a WireApproval),
    /// A step of making or setting up its worktree failed.
    SetupFailed,
    /// A turn ended by itself.
    Ended,
}

impl News<'_> {
    fn reason(&self) -> Reason {
        match self {
            Self::Asks(_) | Self::SetupFailed => Reason::NeedsYou,
            Self::Ended => Reason::TurnEnded,
        }
    }
}

impl Known {
    fn needs_you(&self) -> bool {
        !self.requests.is_empty() || self.setup_failed
    }

    /// Take in what `thread`'s row says; what of it is news.
    fn hear<'a>(&mut self, thread: &'a WireThread) -> Option<News<'a>> {
        let asks = thread
            .approvals
            .iter()
            .rfind(|approval| !self.requests.contains(&approval.request_id));
        self.requests = thread
            .approvals
            .iter()
            .map(|approval| approval.request_id.clone())
            .collect();
        let setup = thread.worktree.as_ref().and_then(|it| it.setup.as_ref());
        let failed = setup.is_some_and(|setup| setup.can_retry);
        let setup_failed = failed && !self.setup_failed;
        self.setup_failed = failed;
        // Turns only count up. The number stays known while a row leaves it
        // out, so one that comes back (a queued message was removed) is not
        // told twice.
        let ended = thread.ended_turn > self.ended;
        self.ended = self.ended.max(thread.ended_turn);
        self.at_its_end = thread.ended_turn.is_some();
        asks.map(News::Asks)
            .or(setup_failed.then_some(News::SetupFailed))
            .or(ended.then_some(News::Ended))
    }
}

/// How much of a command or a question a notification says, in characters:
/// about what the system shows of it.
const SAID: usize = 120;

/// What the agent that sent `approval` wants, as a notification says it.
fn asks(approval: &WireApproval) -> String {
    match &approval.kind {
        WireRequestKind::Tool => match said(&approval.subject) {
            subject if subject.is_empty() => format!("Wants to use {}", approval.tool),
            subject => format!("Wants to use {}: {subject}", approval.tool),
        },
        WireRequestKind::Question { questions } => match questions.as_slice() {
            [question] => format!("Asks: {}", said(&question.question)),
            questions => format!("Has {} questions", questions.len()),
        },
        WireRequestKind::Plan { .. } => "Has a plan for you to approve".to_owned(),
        WireRequestKind::Threads { threads } => match threads.len() {
            1 => "Wants to create a thread".to_owned(),
            count => format!("Wants to create {count} threads"),
        },
    }
}

/// How the turn ended that left its thread in `status`.
fn ended(status: WireThreadStatus) -> &'static str {
    match status {
        WireThreadStatus::Failed => "Failed",
        WireThreadStatus::UsageLimited { .. } => "Stopped at a usage limit",
        _ => "Finished",
    }
}

/// `text` on one line, cut at [`SAID`].
fn said(text: &str) -> String {
    let line = one_line(text);
    match line.char_indices().nth(SAID) {
        Some((end, _)) => format!("{}…", line[..end].trim_end()),
        None => line,
    }
}

#[cfg(test)]
mod tests {
    use oneiric_protocol::{WireQuestion, WireWorktree, WireWorktreeSetup, WireWorktreeStatus};

    use super::super::preferences::assert_rows_change_every_field;
    use super::*;

    /// Looking at the thread.
    const HERE: Looking = Looking {
        in_front: true,
        at: Some(ThreadId::new(7)),
    };

    const AWAY: Looking = Looking {
        in_front: false,
        at: None,
    };

    fn id() -> ThreadId {
        ThreadId::new(7)
    }

    fn thread(status: WireThreadStatus, ended_turn: Option<u64>) -> WireThread {
        WireThread {
            ended_turn,
            created_by: None,
            context: None,
            effort: None,
            model: None,
            thread_id: id(),
            project_id: None,
            title: "Fix the login".into(),
            created_at_ms: 0,
            archived_at_ms: None,
            status,
            approvals: Vec::new(),
            queue: Vec::new(),
            queue_paused: false,
            auto_resume: None,
            retry_turns: Vec::new(),
            permission_mode: None,
            worktree: None,
            git: None,
            seed: None,
            terminal: None,
        }
    }

    fn running() -> WireThread {
        thread(WireThreadStatus::Running, None)
    }

    fn finished(turn: u64) -> WireThread {
        thread(WireThreadStatus::Idle, Some(turn))
    }

    fn approval(request_id: &str, subject: &str, kind: WireRequestKind) -> WireApproval {
        WireApproval {
            request_id: request_id.into(),
            tool: "Bash".into(),
            subject: subject.into(),
            description: None,
            tool_call: None,
            kind,
            always: None,
            asked_by: None,
            requested_at_ms: 0,
        }
    }

    fn asking(requests: &[&str]) -> WireThread {
        let approvals = requests
            .iter()
            .map(|id| approval(id, "npm test", WireRequestKind::Tool));
        WireThread {
            approvals: approvals.collect(),
            ..thread(WireThreadStatus::NeedsApproval, None)
        }
    }

    /// The model once it has heard of a running thread.
    fn heard() -> NotificationsModel {
        let mut model = NotificationsModel::default();
        let changes = model.show_snapshot(
            &[running()],
            |_| About::default(),
            AWAY,
            &NotificationPreferences::default(),
        );
        assert_eq!(changes, []);
        model
    }

    /// What a change to the thread does, with the default preferences.
    fn change(
        model: &mut NotificationsModel,
        thread: &WireThread,
        looking: Looking,
    ) -> Option<NotificationChange> {
        let preferences = NotificationPreferences::default();
        model.thread_changed(thread, About::default(), looking, &preferences)
    }

    fn posted(body: &str) -> Option<NotificationChange> {
        Some(NotificationChange::Post(Notification {
            thread_id: id(),
            title: "Fix the login".into(),
            body: body.into(),
        }))
    }

    fn dismissed() -> Option<NotificationChange> {
        Some(NotificationChange::Dismiss(id()))
    }

    #[test]
    fn each_preference_has_a_row_that_can_change_it() {
        assert_rows_change_every_field::<NotificationPreferences>();
    }

    #[test]
    fn a_turns_end_is_told_once_with_how_it_ended() {
        let limited = WireThreadStatus::UsageLimited { resets_at_ms: None };
        for (status, says) in [
            (WireThreadStatus::Idle, "Finished"),
            (WireThreadStatus::Failed, "Failed"),
            (limited, "Stopped at a usage limit"),
        ] {
            let mut model = heard();
            let ended = thread(status, Some(1));
            assert_eq!(change(&mut model, &ended, AWAY), posted(says));
            // Its row changes again: a rename, a git action.
            assert_eq!(change(&mut model, &ended, AWAY), None);
        }
    }

    /// The daemon leaves the number out for a turn the user stopped, or one
    /// a queued message follows.
    #[test]
    fn an_idle_thread_with_no_ended_turn_says_nothing() {
        let idle = thread(WireThreadStatus::Idle, None);
        assert_eq!(change(&mut heard(), &idle, AWAY), None);
    }

    /// A message queued behind a git action hides the ended turn until it
    /// is sent, or removed.
    #[test]
    fn an_ended_turn_that_comes_back_is_not_told_twice() {
        let mut model = heard();
        assert_eq!(change(&mut model, &finished(1), AWAY), posted("Finished"));
        let queued = thread(WireThreadStatus::Idle, None);
        assert_eq!(change(&mut model, &queued, AWAY), dismissed());
        assert_eq!(change(&mut model, &finished(1), AWAY), None);
        assert_eq!(change(&mut model, &finished(2), AWAY), posted("Finished"));
    }

    #[test]
    fn a_thread_that_goes_on_takes_its_notification_back() {
        let mut model = heard();
        change(&mut model, &finished(1), AWAY);
        assert_eq!(change(&mut model, &running(), AWAY), dismissed());
        assert_eq!(change(&mut model, &running(), AWAY), None);
    }

    #[test]
    fn each_new_request_is_told_until_all_are_answered() {
        let mut model = heard();
        let says = posted("Wants to use Bash: npm test");
        assert_eq!(change(&mut model, &asking(&["a"]), AWAY), says);
        assert_eq!(change(&mut model, &asking(&["a"]), AWAY), None);
        assert_eq!(change(&mut model, &asking(&["a", "b"]), AWAY), says);
        assert_eq!(change(&mut model, &asking(&["a"]), AWAY), None);
        assert_eq!(change(&mut model, &running(), AWAY), dismissed());
    }

    #[test]
    fn a_request_says_what_is_asked() {
        let question = |question: &str| WireQuestion {
            header: "h".into(),
            question: question.into(),
            options: Vec::new(),
            multi_select: false,
        };
        let questions = |asked: &[&str]| WireRequestKind::Question {
            questions: asked.iter().map(|asked| question(asked)).collect(),
        };
        let tool = || WireRequestKind::Tool;
        let long = "x".repeat(SAID + 1);
        let cut = format!("Wants to use Bash: {}…", "x".repeat(SAID));
        for (subject, kind, says) in [
            ("", tool(), "Wants to use Bash"),
            ("cd app\nnpm test", tool(), "Wants to use Bash: cd app …"),
            (&long, tool(), &cut),
            ("", questions(&["Which database?"]), "Asks: Which database?"),
            ("", questions(&["a", "b"]), "Has 2 questions"),
            (
                "",
                WireRequestKind::Plan { plan: "# p".into() },
                "Has a plan for you to approve",
            ),
        ] {
            assert_eq!(asks(&approval("r", subject, kind)), says);
        }
    }

    #[test]
    fn a_project_is_named_after_what_happened() {
        let about = About {
            project: Some("app".into()),
            archived: false,
        };
        let preferences = NotificationPreferences::default();
        let told = heard().thread_changed(&finished(1), about, AWAY, &preferences);
        assert_eq!(told, posted("Finished · app"));
    }

    /// The thread on screen says it itself; what the user saw is not told
    /// once they look away.
    #[test]
    fn the_thread_the_user_looks_at_is_not_told_of() {
        let at_it = Looking {
            in_front: true,
            at: Some(id()),
        };
        let mut model = heard();
        assert_eq!(change(&mut model, &finished(1), at_it), None);
        assert_eq!(change(&mut model, &finished(1), AWAY), None);
    }

    #[test]
    fn another_thread_is_told_of_in_front_unless_turned_off() {
        let elsewhere = Looking {
            in_front: true,
            at: Some(ThreadId::new(1)),
        };
        assert_eq!(
            change(&mut heard(), &finished(1), elsewhere),
            posted("Finished")
        );
        let only_away = NotificationPreferences {
            in_front: false,
            ..Default::default()
        };
        let told = |looking| {
            let mut model = heard();
            model.thread_changed(&finished(1), About::default(), looking, &only_away)
        };
        assert_eq!(told(elsewhere), None);
        assert_eq!(told(AWAY), posted("Finished"));
    }

    #[test]
    fn each_switch_silences_its_own() {
        let on = NotificationPreferences::default();
        let told = |preferences: &NotificationPreferences| {
            let tell = |thread| {
                let mut model = heard();
                let change = model.thread_changed(&thread, About::default(), AWAY, preferences);
                change.is_some()
            };
            (tell(asking(&["a"])), tell(finished(1)))
        };
        assert_eq!(told(&on), (true, true));
        let needs_you = on.with("notifications.needsYou", false.into()).unwrap();
        assert_eq!(told(&needs_you), (false, true));
        let turn_ends = on.with("notifications.turnEnds", false.into()).unwrap();
        assert_eq!(told(&turn_ends), (true, false));
        let show = on.with(SHOW_NOTIFICATIONS, false.into()).unwrap();
        assert_eq!(told(&show), (false, false));
    }

    #[test]
    fn an_archived_thread_is_not_told_of_and_loses_what_it_had() {
        let preferences = NotificationPreferences::default();
        let mut model = heard();
        let archived = |model: &mut NotificationsModel, thread: &WireThread| {
            let about = About {
                project: None,
                archived: true,
            };
            model.thread_changed(thread, about, AWAY, &preferences)
        };
        assert_eq!(archived(&mut model, &finished(1)), None);
        change(&mut model, &finished(2), AWAY);
        assert_eq!(archived(&mut model, &finished(2)), dismissed());
    }

    #[test]
    fn seeing_deleting_or_turning_off_takes_a_notification_back_once() {
        let mut model = heard();
        change(&mut model, &finished(1), AWAY);
        assert_eq!(model.seen(id()), dismissed());
        assert_eq!(model.seen(id()), None);
        change(&mut model, &finished(2), AWAY);
        assert_eq!(model.dismiss_all(), Vec::from_iter(dismissed()));
        change(&mut model, &finished(3), AWAY);
        assert_eq!(model.remove(id()), dismissed());
        assert_eq!(model.remove(id()), None);
    }

    /// The app opens on threads that ended or wait: that is on screen, not
    /// news. What happened while the connection was gone is.
    #[test]
    fn a_first_snapshot_is_old_news_and_a_later_one_is_not() {
        let preferences = NotificationPreferences::default();
        let mut model = NotificationsModel::default();
        let mut show = |threads: &[WireThread]| {
            model.show_snapshot(threads, |_| About::default(), AWAY, &preferences)
        };
        assert_eq!(show(&[finished(1)]), []);
        assert_eq!(show(&[finished(1)]), []);
        assert_eq!(show(&[finished(2)]), Vec::from_iter(posted("Finished")));
        assert_eq!(show(&[]), Vec::from_iter(dismissed()));
    }

    /// Made while the connection was gone, by an agent or another client.
    #[test]
    fn a_thread_new_in_a_later_snapshot_is_told_of() {
        let preferences = NotificationPreferences::default();
        let mut model = NotificationsModel::default();
        let mut show = |threads: &[WireThread]| {
            model.show_snapshot(threads, |_| About::default(), AWAY, &preferences)
        };
        assert_eq!(show(&[]), []);
        assert_eq!(show(&[finished(1)]), Vec::from_iter(posted("Finished")));
        assert_eq!(model.reset(), Vec::from_iter(dismissed()));
        let after_reset =
            model.show_snapshot(&[finished(1)], |_| About::default(), AWAY, &preferences);
        assert_eq!(after_reset, []);
    }

    #[test]
    fn a_worktree_that_could_not_be_set_up_is_told_until_it_is_dealt_with() {
        let set_up = |can_retry| WireThread {
            worktree: Some(Box::new(WireWorktree {
                branch: "fix-login".into(),
                status: WireWorktreeStatus::Creating,
                setup_failure: None,
                setup: Some(WireWorktreeSetup {
                    steps: Vec::new(),
                    script: None,
                    can_retry,
                    can_skip: false,
                }),
            })),
            ..thread(WireThreadStatus::Idle, None)
        };
        let mut model = heard();
        assert_eq!(change(&mut model, &set_up(false), AWAY), None);
        let says = posted("Its worktree could not be set up");
        assert_eq!(change(&mut model, &set_up(true), AWAY), says);
        assert_eq!(change(&mut model, &set_up(true), AWAY), None);
        assert_eq!(change(&mut model, &set_up(false), AWAY), dismissed());
    }

    /// Its threads' rows do not change.
    #[test]
    fn archiving_a_project_takes_its_threads_notifications_back() {
        let mut model = heard();
        change(&mut model, &finished(1), AWAY);
        assert_eq!(model.project_changed(|_| false), []);
        assert_eq!(model.project_changed(|_| true), Vec::from_iter(dismissed()));
        assert_eq!(model.project_changed(|_| true), []);
    }

    /// Another log's threads are not these, whatever their numbers.
    #[test]
    fn a_reset_forgets_every_thread() {
        let mut model = heard();
        change(&mut model, &finished(5), AWAY);
        assert_eq!(model.reset(), Vec::from_iter(dismissed()));
        assert_eq!(change(&mut model, &finished(1), AWAY), posted("Finished"));
    }

    /// The app starts with an earlier run's notification of the thread, and
    /// the daemon sends `threads`.
    fn started_with_one_left(
        threads: &[WireThread],
        archived: bool,
    ) -> (NotificationsModel, Vec<NotificationChange>) {
        let mut model = NotificationsModel::default();
        assert_eq!(model.left_by_earlier_run([id()], |_| archived), []);
        let about = |_| About {
            archived,
            project: None,
        };
        let changes =
            model.show_snapshot(threads, about, AWAY, &NotificationPreferences::default());
        (model, changes)
    }

    #[test]
    fn a_notification_an_earlier_run_left_stays_until_it_is_seen() {
        for thread in [finished(1), asking(&["a"])] {
            let (mut model, changes) = started_with_one_left(&[thread], false);
            assert_eq!(changes, []);
            assert_eq!(model.seen(id()), Some(NotificationChange::Dismiss(id())));
            assert_eq!(model.seen(id()), None);
        }
    }

    #[test]
    fn a_notification_an_earlier_run_left_goes_once_it_is_not_true() {
        let gone = [NotificationChange::Dismiss(id())];
        assert_eq!(started_with_one_left(&[running()], false).1, gone);
        assert_eq!(started_with_one_left(&[finished(1)], true).1, gone);
        assert_eq!(started_with_one_left(&[], false).1, gone);

        let (mut model, _) = started_with_one_left(&[finished(1)], false);
        let changed = change(&mut model, &running(), AWAY);
        assert_eq!(changed, Some(NotificationChange::Dismiss(id())));
    }

    /// The system may say what an earlier run left only after the daemon has
    /// sent the threads.
    #[test]
    fn a_notification_an_earlier_run_left_is_taken_over_late_too() {
        let gone = [NotificationChange::Dismiss(id())];
        let loaded = |thread: WireThread| {
            let mut model = heard();
            assert_eq!(change(&mut model, &thread, HERE), None);
            model
        };
        let mut model = loaded(finished(1));
        assert_eq!(model.left_by_earlier_run([id()], |_| false), []);
        assert_eq!(model.seen(id()), Some(gone[0].clone()));

        assert_eq!(heard().left_by_earlier_run([id()], |_| false), gone);
        let mut model = loaded(finished(1));
        assert_eq!(model.left_by_earlier_run([id()], |_| true), gone);

        // This run's own took its place: it is taken back for its own reason.
        let mut model = heard();
        change(&mut model, &asking(&["a"]), AWAY);
        assert_eq!(model.left_by_earlier_run([id()], |_| false), []);
        assert_eq!(change(&mut model, &running(), AWAY), dismissed());
    }

    #[test]
    fn turning_notifications_off_also_takes_back_what_an_earlier_run_left() {
        let gone = [NotificationChange::Dismiss(id())];
        let mut model = NotificationsModel::default();
        model.left_by_earlier_run([id()], |_| false);
        assert_eq!(model.dismiss_all(), gone);
        let (mut model, _) = started_with_one_left(&[finished(1)], false);
        assert_eq!(model.dismiss_all(), gone);
    }
}
