//! The left sidebar's rows: a flat list (so it can be virtualized) of each
//! project's header followed by its threads, then the threads in no project
//! under a header of their own (Zed's sidebar flattens its project groups
//! the same way). What is archived is not among them: the sidebar footer's
//! clock swaps them for the archive's rows, as Zed's swaps its thread list
//! for its history. [`entries`] and [`archived_entries`] work them out from
//! the rows the daemon sent and this window's own state ([`Shown`]); they
//! keep nothing.

use std::collections::{HashMap, HashSet};

use oneiric_protocol::github::WirePullRequest;
use oneiric_protocol::{ThreadId, WireThreadStatus, WireWorktree, WireWorktreeStatus};

use super::{Group, ProjectRow, Selection, Target, ThreadRow, group_name, runs_turn};
use crate::view_model::reviews;
use crate::view_model::usage::format_duration;
use crate::view_model::{AgentKind, Tone, age};

/// What a thread is doing, as its row's second line says it after its age
/// (the design's "time · status"), in a tone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowStatus {
    pub label: String,
    pub tone: Tone,
}

impl RowStatus {
    /// `status` as of `now_ms`; nothing while it is idle. A wait for a
    /// usage limit counts down to its reset (the agent goes on by itself
    /// then), as the usage meter does, and so does a turn a usage limit
    /// stopped ("Limited", the meter's word); a failed one says so in the
    /// error tone. Both stay until the next turn starts.
    pub fn of(status: WireThreadStatus, now_ms: u64) -> Option<Self> {
        let (label, tone) = match status {
            WireThreadStatus::Idle => return None,
            WireThreadStatus::Running => ("Running".to_owned(), Tone::Accent),
            WireThreadStatus::WaitingForUsageLimit { resets_at_ms } => {
                let label = match resets_at_ms.filter(|at| *at > now_ms) {
                    Some(at) => format!("Waiting for limit · {}", format_duration(at - now_ms)),
                    None => "Waiting for limit".to_owned(),
                };
                (label, Tone::Warning)
            }
            WireThreadStatus::Failed => ("Failed".to_owned(), Tone::Error),
            WireThreadStatus::UsageLimited { resets_at_ms } => {
                let label = match resets_at_ms.filter(|at| *at > now_ms) {
                    Some(at) => format!("Limited · {}", format_duration(at - now_ms)),
                    None => "Limited".to_owned(),
                };
                (label, Tone::Warning)
            }
            WireThreadStatus::NeedsApproval => ("Needs approval".to_owned(), Tone::Warning),
        };
        Some(Self { label, tone })
    }

    /// How `worktree` stands, for a thread no turn says more of: being
    /// made or set up, or failed; nothing once it is ready.
    pub fn of_worktree(worktree: &WireWorktree) -> Option<Self> {
        let (label, tone) = match (&worktree.status, &worktree.setup_failure) {
            // Git made it; its files are being copied in.
            (WireWorktreeStatus::Creating, _) if copying(worktree) => {
                ("Copying files…", Tone::Accent)
            }
            (WireWorktreeStatus::Creating, _) => ("Making worktree…", Tone::Accent),
            (WireWorktreeStatus::SettingUp { .. }, _) => ("Setting up…", Tone::Accent),
            (WireWorktreeStatus::Ready { .. }, Some(_)) => ("Setup failed", Tone::Warning),
            (WireWorktreeStatus::Ready { .. }, None) => return None,
            (WireWorktreeStatus::Failed { .. }, _) => ("Worktree failed", Tone::Error),
        };
        Some(Self {
            label: label.to_owned(),
            tone,
        })
    }

    /// "Needs answer" rather than "Needs approval" while the agent waits
    /// for answers to its questions (board 25).
    pub fn asking(mut self, approvals: &[oneiric_protocol::WireApproval]) -> Self {
        if matches!(
            approvals.first().map(|approval| &approval.kind),
            Some(oneiric_protocol::WireRequestKind::Question { .. })
        ) {
            self.label = "Needs answer".to_owned();
        }
        self
    }

    /// What `thread` waits for the user for ("Needs approval", "Needs
    /// answer"), if it does.
    fn needs_user(thread: &ThreadRow, now_ms: u64) -> Option<Self> {
        Some(thread.status)
            .filter(|status| *status == WireThreadStatus::NeedsApproval)
            .and_then(|status| Self::of(status, now_ms))
            .map(|status| status.asking(&thread.approvals))
    }

    /// What a thread listed in the archive says: "Finishing…" while the
    /// turn it was archived in still runs (the daemon archives it at once
    /// and lets that turn end; it is fully archived then), else as
    /// [`RowStatus::of`].
    pub fn in_archive(status: WireThreadStatus, now_ms: u64) -> Option<Self> {
        match status {
            WireThreadStatus::Running
            | WireThreadStatus::NeedsApproval
            | WireThreadStatus::WaitingForUsageLimit { .. } => Some(Self {
                label: FINISHING_LABEL.to_owned(),
                tone: Tone::Accent,
            }),
            _ => Self::of(status, now_ms),
        }
    }
}

/// An archived thread whose turn still runs, in the archive.
const FINISHING_LABEL: &str = "Finishing…";

/// One row of the left sidebar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidebarEntry {
    /// A group's header: its name, how many threads it has, whether they
    /// are hidden, whether the draft being written is for it, what its
    /// new-thread button is called, whether its name is being edited, and
    /// whether the project is archived (it is then listed in the archive
    /// and takes no new threads).
    Group {
        group: Group,
        name: String,
        thread_count: usize,
        new_thread_label: String,
        collapsed: bool,
        drafting: bool,
        renaming: bool,
        archived: bool,
    },
    /// A thread in the group above it, whether its title is being edited,
    /// whether it is in the archive (archived, or in an archived project),
    /// and, for an archived thread listed on its own there, its project's
    /// name (or [`NO_PROJECT`](super::NO_PROJECT)). Its row shows the agent
    /// that runs it and when it was created
    /// ([`age`](crate::view_model::age)).
    ///
    /// Every thread runs on Claude, so every row shows its mark. `age` is
    /// how long ago it was created, and `status` what it is doing, or,
    /// while it is idle, its pull request (its number, "CI failing", a
    /// merged one's number in the merged tone; nothing without one), both
    /// as of
    /// [`WorkspaceModel::set_now`](super::WorkspaceModel::set_now).
    Thread {
        id: ThreadId,
        title: String,
        agent: AgentKind,
        age: String,
        status: Option<RowStatus>,
        selected: bool,
        renaming: bool,
        archived: bool,
        meta: Option<String>,
    },
    /// Under an open project that has no threads (and is not archived):
    /// a quiet line that says so, as Zed's threads sidebar has it.
    NoThreads { group: Group },
}

impl SidebarEntry {
    /// Whether the row is two lines (a thread: its title over its age) and
    /// so [`RowHeight::Thread`](crate::theme::RowHeight::Thread) tall; the
    /// others are one.
    pub fn is_two_line(&self) -> bool {
        matches!(self, SidebarEntry::Thread { .. })
    }
}

/// This window's own state that the rows depend on.
pub(super) struct Shown<'a> {
    pub now_ms: u64,
    pub collapsed: &'a HashSet<Group>,
    pub selection: Selection,
    pub renaming: Option<Target>,
    /// Each thread's pull request, as the daemon last read it.
    pub pull_requests: &'a HashMap<ThreadId, WirePullRequest>,
}

/// Whether the review `review` of `parent` is at work while `parent` is
/// archived: what it needs would be out of sight on its parent's row.
pub(super) fn works_alone(review: &ThreadRow, parent: &ThreadRow) -> bool {
    parent.archived && !review.archived && runs_turn(review.status)
}

/// The threads the sidebar lists: `threads` without the reviews (ADR
/// 0024), whose rows are in their parents' subagents panes, and what the
/// first review of each parent that needs the user asks for, to show on
/// the parent's row. An archived review keeps a row in the archive, the
/// one place it can be taken out of, and one at work for an archived
/// thread has a row of its own ([`works_alone`]).
fn listed(threads: &[ThreadRow], now_ms: u64) -> (Vec<&ThreadRow>, HashMap<ThreadId, RowStatus>) {
    let parents: HashMap<ThreadId, &ThreadRow> =
        threads.iter().map(|thread| (thread.id, thread)).collect();
    let mut asking = HashMap::new();
    let mut listed = Vec::with_capacity(threads.len());
    for thread in threads {
        let parent = reviews::of(thread)
            .map(|(parent, ..)| parent)
            .and_then(|parent| parents.get(&parent).copied());
        let Some(parent) = parent else {
            listed.push(thread);
            continue;
        };
        if thread.archived || works_alone(thread, parent) {
            listed.push(thread);
        }
        if let Some(needs) = RowStatus::needs_user(thread, now_ms) {
            asking.entry(parent.id).or_insert(RowStatus {
                label: format!("Review {}", needs.label.to_lowercase()),
                tone: needs.tone,
            });
        }
    }
    (listed, asking)
}

/// The sidebar's rows, top to bottom:
///
/// - every project not archived (in the order given), with its threads
///   that are not archived (in the order given) unless it is collapsed;
/// - the threads in no project that are not archived, if there are any.
pub(super) fn entries(
    projects: &[ProjectRow],
    threads: &[ThreadRow],
    shown: &Shown<'_>,
) -> Vec<SidebarEntry> {
    let (threads, asking) = listed(threads, shown.now_ms);
    let mut active: HashMap<Group, Vec<&ThreadRow>> = HashMap::new();
    for &thread in &threads {
        if !thread.archived && !in_archived_project(projects, thread) {
            active.entry(thread.group()).or_default().push(thread);
        }
    }
    let groups = projects
        .iter()
        .filter(|project| !project.archived)
        .map(|project| Group::Project(project.id))
        .chain(
            active
                .contains_key(&Group::NoProject)
                .then_some(Group::NoProject),
        );
    let mut entries = Vec::with_capacity(projects.len() + threads.len());
    for group in groups {
        let threads = active.get(&group).map_or(&[][..], Vec::as_slice);
        let name = group_name(projects, group);
        push_group(&mut entries, group, name, threads, false, &asking, shown);
    }
    entries
}

/// The archive's rows, shown in the sidebar in place of [`entries`]:
///
/// - each archived project with all its threads;
/// - each archived thread of a project that is not, with that project's
///   name.
pub(super) fn archived_entries(
    projects: &[ProjectRow],
    threads: &[ThreadRow],
    shown: &Shown<'_>,
) -> Vec<SidebarEntry> {
    let (threads, asking) = listed(threads, shown.now_ms);
    let mut in_archived: HashMap<Group, Vec<&ThreadRow>> = HashMap::new();
    let mut archived_threads = Vec::new();
    for thread in threads {
        if in_archived_project(projects, thread) {
            in_archived.entry(thread.group()).or_default().push(thread);
        } else if thread.archived {
            archived_threads.push(thread);
        }
    }
    let mut entries = Vec::new();
    for project in projects.iter().filter(|project| project.archived) {
        let group = Group::Project(project.id);
        let threads = in_archived.get(&group).map_or(&[][..], Vec::as_slice);
        push_group(
            &mut entries,
            group,
            project.name.clone(),
            threads,
            true,
            &asking,
            shown,
        );
    }
    for thread in archived_threads {
        let project = group_name(projects, thread.group());
        entries.push(thread_entry(thread, Some(project), true, &asking, shown));
    }
    entries
}

/// Whether `thread` is in a project that is archived (it is then listed
/// with that project, whether or not it is archived itself).
pub(super) fn in_archived_project(projects: &[ProjectRow], thread: &ThreadRow) -> bool {
    thread.project_id.is_some_and(|id| {
        projects
            .iter()
            .any(|project| project.id == id && project.archived)
    })
}

/// `group`'s header, then its `threads` unless it is collapsed.
fn push_group(
    entries: &mut Vec<SidebarEntry>,
    group: Group,
    name: String,
    threads: &[&ThreadRow],
    archived: bool,
    asking: &HashMap<ThreadId, RowStatus>,
    shown: &Shown<'_>,
) {
    let collapsed = shown.collapsed.contains(&group);
    entries.push(SidebarEntry::Group {
        group,
        new_thread_label: format!("New thread in {name}"),
        name,
        thread_count: threads.len(),
        collapsed,
        drafting: shown.selection == Selection::Draft(group),
        renaming: matches!(
            (group, shown.renaming),
            (Group::Project(id), Some(Target::Project(renamed))) if id == renamed
        ),
        archived,
    });
    if collapsed {
        return;
    }
    if threads.is_empty() && !archived {
        entries.push(SidebarEntry::NoThreads { group });
    }
    entries.extend(
        threads
            .iter()
            .map(|thread| thread_entry(thread, None, archived, asking, shown)),
    );
}

/// `thread`'s row; `archived` if it is listed in the archive. What one of
/// its reviews needs the user for (`asking`) goes before what the thread
/// does, but after what the thread itself needs.
fn thread_entry(
    thread: &ThreadRow,
    meta: Option<String>,
    archived: bool,
    asking: &HashMap<ThreadId, RowStatus>,
    shown: &Shown<'_>,
) -> SidebarEntry {
    let review_asks = asking
        .get(&thread.id)
        .filter(|_| archived || thread.status != WireThreadStatus::NeedsApproval);
    SidebarEntry::Thread {
        id: thread.id,
        title: thread.title.clone(),
        agent: AgentKind::ClaudeCode,
        age: age(thread.created_at_ms, shown.now_ms),
        status: if let Some(asks) = review_asks {
            Some(asks.clone())
        } else if archived {
            RowStatus::in_archive(thread.status, shown.now_ms)
        } else {
            RowStatus::of(thread.status, shown.now_ms)
                .map(|status| status.asking(&thread.approvals))
                .or_else(|| thread.worktree.as_ref().and_then(RowStatus::of_worktree))
                .or_else(|| {
                    let pull = shown.pull_requests.get(&thread.id)?;
                    let label = crate::view_model::pull_request::row_label(pull)?;
                    Some(RowStatus {
                        label: label.label,
                        tone: label.tone,
                    })
                })
        },
        selected: shown.selection == Selection::Thread(thread.id),
        renaming: shown.renaming == Some(Target::Thread(thread.id)),
        archived,
        meta,
    }
}

/// The thread to select when `id` leaves the list, as Zed's sidebar picks
/// it: in `entries` (the list as it was, every group open), the next thread
/// in its group, else the one before it; failing that, the next or the one
/// before anywhere in the list. Only threads that `stays` keeps are picked
/// (others may be leaving with it, as a project's do).
pub(super) fn neighbour(
    entries: &[SidebarEntry],
    id: ThreadId,
    stays: impl Fn(ThreadId) -> bool,
) -> Option<ThreadId> {
    let position = entries
        .iter()
        .position(|entry| matches!(entry, SidebarEntry::Thread { id: at, .. } if *at == id))?;
    let header = |entry: &SidebarEntry| matches!(entry, SidebarEntry::Group { .. });
    let start = entries[..position]
        .iter()
        .rposition(header)
        .map_or(0, |header| header + 1);
    let end = entries[position + 1..]
        .iter()
        .position(header)
        .map_or(entries.len(), |offset| position + 1 + offset);
    let thread = |entry: &SidebarEntry| match entry {
        SidebarEntry::Thread { id, .. } if stays(*id) => Some(*id),
        _ => None,
    };
    [(start, end), (0, entries.len())]
        .into_iter()
        .find_map(|(start, end)| {
            entries[position + 1..end]
                .iter()
                .chain(entries[start..position].iter().rev())
                .find_map(thread)
        })
}

/// Whether `worktree`'s running setup step is copying its files in.
fn copying(worktree: &WireWorktree) -> bool {
    worktree.setup.as_ref().is_some_and(|setup| {
        setup.steps.iter().any(|step| {
            step.step == oneiric_protocol::WireSetupStepKind::CopyFiles
                && step.state == oneiric_protocol::WireSetupStepState::Running
        })
    })
}
