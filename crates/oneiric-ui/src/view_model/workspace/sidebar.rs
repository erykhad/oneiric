//! The left sidebar's rows: a flat list (so it can be virtualized) of each
//! project's header followed by its threads, then the threads in no project
//! under a header of their own (Zed's sidebar flattens its project groups
//! the same way). [`entries`] works them out from the rows the daemon sent
//! and this window's own state; it keeps nothing.

use std::collections::{HashMap, HashSet};

use oneiric_protocol::ThreadId;

use super::{Group, NO_PROJECT, ProjectRow, RenameTarget, Selection, ThreadRow};

/// One row of the left sidebar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidebarEntry {
    /// A group's header: its name, how many threads it has, whether they
    /// are hidden, whether the draft being written is for it, what its
    /// new-thread button is called, and whether its name is being edited.
    Group {
        group: Group,
        name: String,
        thread_count: usize,
        new_thread_label: String,
        collapsed: bool,
        drafting: bool,
        renaming: bool,
    },
    /// A thread in the group above it, and whether its title is being
    /// edited.
    Thread {
        id: ThreadId,
        title: String,
        selected: bool,
        renaming: bool,
    },
}

/// The sidebar's rows, top to bottom: every project (in the order given)
/// with its threads (in the order given) unless it is `collapsed`, then the
/// threads in no project, if there are any.
pub(super) fn entries(
    projects: &[ProjectRow],
    threads: &[ThreadRow],
    collapsed: &HashSet<Group>,
    selection: Selection,
    renaming: Option<RenameTarget>,
) -> Vec<SidebarEntry> {
    let mut by_group: HashMap<Group, Vec<&ThreadRow>> = HashMap::new();
    for thread in threads {
        by_group.entry(thread.group()).or_default().push(thread);
    }
    let groups = projects
        .iter()
        .map(|project| (Group::Project(project.id), project.name.clone()))
        .chain(
            by_group
                .contains_key(&Group::NoProject)
                .then(|| (Group::NoProject, NO_PROJECT.to_owned())),
        );
    let mut entries = Vec::with_capacity(projects.len() + threads.len() + 1);
    for (group, name) in groups {
        let collapsed = collapsed.contains(&group);
        let threads = by_group.get(&group).map_or(&[][..], Vec::as_slice);
        entries.push(SidebarEntry::Group {
            group,
            new_thread_label: format!("New thread in {name}"),
            name,
            thread_count: threads.len(),
            collapsed,
            drafting: selection == Selection::Draft(group),
            renaming: matches!(
                (group, renaming),
                (Group::Project(id), Some(RenameTarget::Project(renamed))) if id == renamed
            ),
        });
        if collapsed {
            continue;
        }
        for thread in threads {
            entries.push(SidebarEntry::Thread {
                id: thread.id,
                title: thread.title.clone(),
                selected: selection == Selection::Thread(thread.id),
                renaming: renaming == Some(RenameTarget::Thread(thread.id)),
            });
        }
    }
    entries
}
