//! The left sidebar's rows: a flat list (so it can be virtualized) of each
//! project's header followed by its threads, then the threads in no project
//! under a header of their own (Zed's sidebar flattens its project groups
//! the same way), then what is archived under one "Archived" header.
//! [`entries`] works them out from the rows the daemon sent and this
//! window's own state ([`Shown`]); it keeps nothing.

use std::collections::{HashMap, HashSet};

use oneiric_protocol::ThreadId;

use super::{Group, ProjectRow, Selection, Target, ThreadRow, group_name};
use crate::view_model::{AgentKind, age};

/// One row of the left sidebar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidebarEntry {
    /// A group's header: its name, how many threads it has, whether they
    /// are hidden, whether the draft being written is for it, what its
    /// new-thread button is called, whether its name is being edited, and
    /// whether the project is archived (it is then listed under
    /// [`SidebarEntry::Archived`] and takes no new threads).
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
    /// whether it is archived, and, for an archived thread listed on its
    /// own under [`SidebarEntry::Archived`], its project's name (or
    /// [`NO_PROJECT`](super::NO_PROJECT)). Its row shows the agent that
    /// runs it and when it was created ([`age`](crate::view_model::age)).
    ///
    /// Threads have no runs yet, so no agent: every thread shows Claude
    /// Code's mark, a placeholder until the daemon says which agent runs
    /// it. `age` is how long ago it was created, as of
    /// [`WorkspaceModel::set_now`](super::WorkspaceModel::set_now).
    Thread {
        id: ThreadId,
        title: String,
        agent: AgentKind,
        age: String,
        selected: bool,
        renaming: bool,
        archived: bool,
        meta: Option<String>,
    },
    /// Under an open project that has no threads (and is not archived):
    /// a quiet line that says so, as Zed's threads sidebar has it.
    NoThreads { group: Group },
    /// The header of what is archived: how many projects and threads it
    /// lists (a project counts once, with its threads), and whether they
    /// are hidden. There is none while nothing is archived.
    Archived { count: usize, collapsed: bool },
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
    pub archived_open: bool,
    pub selection: Selection,
    pub renaming: Option<Target>,
}

/// The sidebar's rows, top to bottom:
///
/// - every project not archived (in the order given), with its threads
///   that are not archived (in the order given) unless it is collapsed;
/// - the threads in no project that are not archived, if there are any;
/// - if anything is archived, the "Archived" header and, while it is open,
///   each archived project with all its threads, then each archived
///   thread of a project that is not, with that project's name.
pub(super) fn entries(
    projects: &[ProjectRow],
    threads: &[ThreadRow],
    shown: &Shown<'_>,
) -> Vec<SidebarEntry> {
    let archived_project = |group: Group| {
        group.project_id().is_some_and(|id| {
            projects
                .iter()
                .any(|project| project.id == id && project.archived)
        })
    };
    let mut active: HashMap<Group, Vec<&ThreadRow>> = HashMap::new();
    let mut in_archived_project: HashMap<Group, Vec<&ThreadRow>> = HashMap::new();
    let mut archived_threads = Vec::new();
    for thread in threads {
        let group = thread.group();
        if archived_project(group) {
            in_archived_project.entry(group).or_default().push(thread);
        } else if thread.archived {
            archived_threads.push(thread);
        } else {
            active.entry(group).or_default().push(thread);
        }
    }
    let name_of = |group: Group| group_name(projects, group);

    let mut entries = Vec::with_capacity(projects.len() + threads.len() + 2);
    let groups = projects
        .iter()
        .filter(|project| !project.archived)
        .map(|project| Group::Project(project.id))
        .chain(
            active
                .contains_key(&Group::NoProject)
                .then_some(Group::NoProject),
        );
    for group in groups {
        let threads = active.get(&group).map_or(&[][..], Vec::as_slice);
        push_group(&mut entries, group, name_of(group), threads, false, shown);
    }

    let archived_projects: Vec<&ProjectRow> =
        projects.iter().filter(|project| project.archived).collect();
    let count = archived_projects.len() + archived_threads.len();
    if count == 0 {
        return entries;
    }
    entries.push(SidebarEntry::Archived {
        count,
        collapsed: !shown.archived_open,
    });
    if !shown.archived_open {
        return entries;
    }
    for project in archived_projects {
        let group = Group::Project(project.id);
        let threads = in_archived_project
            .get(&group)
            .map_or(&[][..], Vec::as_slice);
        push_group(
            &mut entries,
            group,
            project.name.clone(),
            threads,
            true,
            shown,
        );
    }
    for thread in archived_threads {
        entries.push(thread_entry(thread, Some(name_of(thread.group())), shown));
    }
    entries
}

/// `group`'s header, then its `threads` unless it is collapsed.
fn push_group(
    entries: &mut Vec<SidebarEntry>,
    group: Group,
    name: String,
    threads: &[&ThreadRow],
    archived: bool,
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
            .map(|thread| thread_entry(thread, None, shown)),
    );
}

fn thread_entry(thread: &ThreadRow, meta: Option<String>, shown: &Shown<'_>) -> SidebarEntry {
    SidebarEntry::Thread {
        id: thread.id,
        title: thread.title.clone(),
        agent: AgentKind::ClaudeCode,
        age: age(thread.created_at_ms, shown.now_ms),
        selected: shown.selection == Selection::Thread(thread.id),
        renaming: shown.renaming == Some(Target::Thread(thread.id)),
        archived: thread.archived,
        meta,
    }
}
