//! What the composers hold besides their words, and what they offer
//! (ADR 0025): each one's attachments, the files, issues and pull requests
//! found to mention, and the commands and skills a message can start with.
//!
//! A file mentioned in the words is part of them (`@src/limit.rs`, which
//! Claude reads itself); one attached, an image, an issue or a pull
//! request is a chip over them. The daemon finds everything; this model
//! keeps what it is sent for the latest question and words it.

use std::collections::HashMap;
use std::ops::Range;

use oneiric_protocol::composer::{
    WireAttachment, WireCommandOrigin, WireFoundFile, WirePlace, WireSlashCommand,
};
use oneiric_protocol::start::{WireStartKind, WireStartPoint};

use super::workspace::Selection;

/// The first id of this model's questions, far from the start pickers', so
/// an answer finds whose it is.
const FIRST_QUESTION: u64 = 1 << 32;

/// A chip over a composer's words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chip {
    /// Its number, for the button that takes it off.
    pub id: u64,
    pub kind: ChipKind,
    pub label: String,
    /// All of it: a file's path, an issue's title.
    pub tooltip: String,
    /// It is a pasted image on its way to the daemon.
    pub saving: bool,
}

/// What a [`Chip`] or a [`MentionRow`] stands for, for its icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChipKind {
    File,
    Folder,
    Image,
    Issue,
    PullRequest,
}

/// The chip for `attachment`, as the conversation shows it too.
pub fn chip(id: u64, attachment: &WireAttachment) -> Chip {
    let (kind, label, tooltip) = match attachment {
        WireAttachment::File { path } => (ChipKind::File, name_of(path), path.clone()),
        WireAttachment::Image { path } => (ChipKind::Image, name_of(path), path.clone()),
        WireAttachment::Issue { number, title } => (
            ChipKind::Issue,
            format!("#{number} {title}"),
            format!("Issue #{number}: {title}"),
        ),
        WireAttachment::PullRequest { number, title } => (
            ChipKind::PullRequest,
            format!("#{number} {title}"),
            format!("Pull request #{number}: {title}"),
        ),
    };
    Chip {
        id,
        kind,
        label,
        tooltip,
        saving: false,
    }
}

/// A path's last part.
pub fn name_of(path: &str) -> String {
    path.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(path)
        .to_owned()
}

/// The folder a path's last part is in; empty for one at the top.
pub fn folder_of(path: &str) -> String {
    path.trim_end_matches(['/', '\\'])
        .rsplit_once(['/', '\\'])
        .map_or_else(String::new, |(folder, _)| folder.to_owned())
}

/// The file or image at `path`, as an attachment.
pub fn attachment_at(path: &str) -> WireAttachment {
    let extension = name_of(path)
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_lowercase());
    let path = path.to_owned();
    match extension.as_deref() {
        Some("png" | "jpg" | "jpeg" | "gif" | "webp") => WireAttachment::Image { path },
        _ => WireAttachment::File { path },
    }
}

/// `path` as Claude reads a mention of it: in quotes when it has anything
/// a bare one ends at.
pub fn mention(path: &str) -> String {
    let plain = |c: char| c.is_alphanumeric() || "/\\:._-+".contains(c);
    if path.chars().all(plain) {
        format!("@{path}")
    } else {
        format!("@\"{path}\"")
    }
}

/// Something attached to a composer.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Attached {
    id: u64,
    /// `None` for a pasted image the daemon has not kept yet.
    what: Option<WireAttachment>,
}

/// A question to send the daemon, with the id its answer comes under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MentionSearch {
    Files {
        id: u64,
        query: String,
    },
    /// Open issues or pull requests of the project's repository.
    GitHub {
        id: u64,
        kind: WireStartKind,
        query: String,
    },
}

/// A part of the mention list, under a heading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MentionSection {
    pub heading: &'static str,
    pub rows: Vec<MentionRow>,
}

/// One thing to mention.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MentionRow {
    pub pick: MentionPick,
    pub kind: ChipKind,
    pub label: String,
    /// The folder a file is in.
    pub note: String,
}

/// What a [`MentionRow`] mentions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MentionPick {
    File { path: String },
    Attach(WireAttachment),
}

impl MentionPick {
    /// What goes in the words for it, and what is shown of it there.
    pub fn token(&self) -> (String, String) {
        match self {
            Self::File { path } => (mention(path), name_of(path)),
            Self::Attach(attachment) => match attachment {
                WireAttachment::Issue { number, .. }
                | WireAttachment::PullRequest { number, .. } => {
                    (format!("#{number}"), format!("#{number}"))
                }
                WireAttachment::File { path } | WireAttachment::Image { path } => {
                    (mention(path), name_of(path))
                }
            },
        }
    }
}

/// The answer to one kind of question: the latest one's id, and what came
/// for it (kept until the next one's answer comes).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Found<T> {
    id: u64,
    waiting: bool,
    /// What was asked for last, and what `found` answers.
    asked: String,
    answers: Option<String>,
    found: Vec<T>,
    problem: Option<String>,
}

impl<T> Default for Found<T> {
    fn default() -> Self {
        Self {
            id: 0,
            waiting: false,
            asked: String::new(),
            answers: None,
            found: Vec::new(),
            problem: None,
        }
    }
}

impl<T> Found<T> {
    fn asked(&mut self, id: u64, query: &str) {
        self.id = id;
        self.waiting = true;
        self.asked = query.to_owned();
    }

    /// Whether what was found answers `query`, not an earlier one.
    fn is_for(&self, query: &str) -> bool {
        self.answers.as_deref() == Some(query)
    }

    /// Take the answer to question `id`, if it is the latest.
    fn answered(&mut self, id: u64, answer: Result<Vec<T>, String>) -> bool {
        if self.id != id {
            return false;
        }
        self.waiting = false;
        self.answers = Some(self.asked.clone());
        match answer {
            Ok(found) => {
                self.found = found;
                self.problem = None;
            }
            Err(problem) => {
                self.found.clear();
                self.problem = Some(problem);
            }
        }
        true
    }
}

/// The commands and skills of a folder, as the list shows them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandsShown {
    Asking,
    Listed(Vec<WireSlashCommand>),
    Unknown(String),
}

/// What a command's origin says beside it; nothing for the agent's own.
pub fn origin_note(origin: WireCommandOrigin) -> &'static str {
    match origin {
        WireCommandOrigin::Project => "project",
        WireCommandOrigin::User => "yours",
        WireCommandOrigin::Synced => "claude.ai",
        WireCommandOrigin::BuiltIn => "",
    }
}

/// Every composer's attachments, and what they offer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposerModel {
    last_id: u64,
    attached: HashMap<Selection, Vec<Attached>>,
    query: String,
    files: Found<WireFoundFile>,
    issues: Found<WireStartPoint>,
    pulls: Found<WireStartPoint>,
    commands: HashMap<WirePlace, Found<WireSlashCommand>>,
    /// The list open over a composer, if one is.
    open: Option<OpenList>,
}

impl Default for ComposerModel {
    fn default() -> Self {
        Self {
            last_id: FIRST_QUESTION,
            attached: HashMap::new(),
            query: String::new(),
            files: Found::default(),
            issues: Found::default(),
            pulls: Found::default(),
            commands: HashMap::new(),
            open: None,
        }
    }
}

impl ComposerModel {
    fn next_id(&mut self) -> u64 {
        self.last_id += 1;
        self.last_id
    }

    /// The chips over composer `of`'s words, in the order attached.
    pub fn chips(&self, of: Selection) -> Vec<Chip> {
        self.attached
            .get(&of)
            .into_iter()
            .flatten()
            .map(|attached| match &attached.what {
                Some(what) => chip(attached.id, what),
                None => Chip {
                    id: attached.id,
                    kind: ChipKind::Image,
                    label: "Pasted image".to_owned(),
                    tooltip: "On its way to the daemon".to_owned(),
                    saving: true,
                },
            })
            .collect()
    }

    /// Attach `what` to composer `of`, unless it is there already.
    pub fn attach(&mut self, of: Selection, what: WireAttachment) {
        let id = self.next_id();
        let attached = self.attached.entry(of).or_default();
        if !attached
            .iter()
            .any(|other| other.what.as_ref() == Some(&what))
        {
            attached.push(Attached {
                id,
                what: Some(what),
            });
        }
    }

    /// An image was pasted into composer `of`: its chip's id, which the
    /// daemon's answer comes under ([`Self::image_saved`]).
    pub fn paste_image(&mut self, of: Selection) -> u64 {
        let id = self.next_id();
        self.attached
            .entry(of)
            .or_default()
            .push(Attached { id, what: None });
        id
    }

    /// The daemon kept the image pasted as `id` at a path, or could not:
    /// then its chip goes. Whether the image was still wanted.
    pub fn image_saved(&mut self, id: u64, path: Option<String>) -> bool {
        for attached in self.attached.values_mut() {
            let Some(at) = attached.iter().position(|a| a.id == id) else {
                continue;
            };
            match path {
                Some(path) => attached[at].what = Some(WireAttachment::Image { path }),
                None => drop(attached.remove(at)),
            }
            return true;
        }
        false
    }

    /// Take chip `id` off composer `of`.
    pub fn remove(&mut self, of: Selection, id: u64) {
        if let Some(attached) = self.attached.get_mut(&of) {
            attached.retain(|a| a.id != id);
        }
    }

    /// Whether composer `of` has an image still on its way to the daemon:
    /// its message waits for it.
    pub fn saving(&self, of: Selection) -> bool {
        self.attached
            .get(&of)
            .is_some_and(|attached| attached.iter().any(|a| a.what.is_none()))
    }

    pub fn has_attachments(&self, of: Selection) -> bool {
        self.attached.get(&of).is_some_and(|a| !a.is_empty())
    }

    /// Everything attached to composer `of`, but an image still on its way.
    pub fn attachments(&self, of: Selection) -> Vec<WireAttachment> {
        let attached = self.attached.get(&of).into_iter().flatten();
        attached.filter_map(|a| a.what.clone()).collect()
    }

    /// Everything attached to composer `of`, which then has nothing: it
    /// goes with its message.
    pub fn take(&mut self, of: Selection) -> Vec<WireAttachment> {
        self.attached
            .remove(&of)
            .into_iter()
            .flatten()
            .filter_map(|attached| attached.what)
            .collect()
    }

    /// Attach `what` to composer `of` again: its message was not sent, or
    /// is being edited.
    pub fn put_back(&mut self, of: Selection, what: Vec<WireAttachment>) {
        for attachment in what {
            self.attach(of, attachment);
        }
    }

    /// The words in composer `from` are composer `to`'s now: the files
    /// attached go with them. Issues and pull requests do not, being
    /// another repository's.
    pub fn carry(&mut self, from: Selection, to: Selection) {
        let carried = self.attached.remove(&from).unwrap_or_default();
        self.attached
            .entry(to)
            .or_default()
            .extend(carried.into_iter().filter(|attached| {
                !matches!(
                    attached.what,
                    Some(WireAttachment::Issue { .. } | WireAttachment::PullRequest { .. })
                )
            }));
    }

    /// Search for `query` to mention: the questions to send, for issues
    /// and pull requests too when the project has a repository
    /// (`with_github`).
    pub fn search(&mut self, query: &str, with_github: bool) -> Vec<MentionSearch> {
        self.query = query.to_owned();
        let id = self.next_id();
        self.files.asked(id, query);
        let mut searches = vec![MentionSearch::Files {
            id,
            query: query.to_owned(),
        }];
        if with_github {
            for kind in [WireStartKind::Issue, WireStartKind::PullRequest] {
                let id = self.next_id();
                match kind {
                    WireStartKind::Issue => self.issues.asked(id, query),
                    _ => self.pulls.asked(id, query),
                }
                searches.push(MentionSearch::GitHub {
                    id,
                    kind,
                    query: query.to_owned(),
                });
            }
        } else {
            self.issues = Found::default();
            self.pulls = Found::default();
        }
        searches
    }

    /// What is searched for now.
    pub fn query(&self) -> &str {
        &self.query
    }

    /// The files found for question `id`; `false` for an earlier one's
    /// answer, which is dropped.
    pub fn files_found(&mut self, id: u64, found: Result<Vec<WireFoundFile>, String>) -> bool {
        self.files.answered(id, found)
    }

    /// The issues or pull requests found for question `id`, as
    /// [`Self::files_found`].
    pub fn points_found(&mut self, id: u64, found: Result<Vec<WireStartPoint>, String>) -> bool {
        self.issues.answered(id, found.clone()) || self.pulls.answered(id, found)
    }

    /// Whether the mention list waits for answers.
    pub fn searching(&self) -> bool {
        self.files.waiting || self.issues.waiting || self.pulls.waiting
    }

    /// What was found to mention, in parts, none empty.
    pub fn mentions(&self) -> Vec<MentionSection> {
        let files = self.files.found.iter().map(|file| MentionRow {
            kind: if file.folder {
                ChipKind::Folder
            } else {
                ChipKind::File
            },
            note: folder_of(&file.path),
            label: name_of(&file.path),
            pick: MentionPick::File {
                path: file.path.clone(),
            },
        });
        let point = |point: &WireStartPoint| {
            let attachment = match point {
                WireStartPoint::Issue { number, title, .. } => WireAttachment::Issue {
                    number: *number,
                    title: title.clone(),
                },
                WireStartPoint::PullRequest { number, title, .. } => WireAttachment::PullRequest {
                    number: *number,
                    title: title.clone(),
                },
                WireStartPoint::Branch { .. } => return None,
            };
            let chip = chip(0, &attachment);
            Some(MentionRow {
                kind: chip.kind,
                label: chip.label,
                note: String::new(),
                pick: MentionPick::Attach(attachment),
            })
        };
        [
            // The rest are for narrowing down by typing.
            ("Files", files.take(12).collect::<Vec<_>>()),
            (
                "Issues",
                self.issues.found.iter().filter_map(point).take(6).collect(),
            ),
            (
                "Pull requests",
                self.pulls.found.iter().filter_map(point).take(6).collect(),
            ),
        ]
        .into_iter()
        .filter(|(_, rows)| !rows.is_empty())
        .map(|(heading, rows)| MentionSection { heading, rows })
        .collect()
    }

    /// Why files, or issues and pull requests, are missing from the list,
    /// in the daemon's words.
    pub fn mention_problem(&self) -> Option<&str> {
        [
            &self.files.problem,
            &self.issues.problem,
            &self.pulls.problem,
        ]
        .into_iter()
        .find_map(|problem| problem.as_deref())
    }

    /// The command list opens for `place`: the id of the question to ask,
    /// unless the answer is on its way. What it listed before shows
    /// meanwhile; the daemon knows whether that is still true.
    pub fn open_commands(&mut self, place: WirePlace) -> Option<u64> {
        let id = self.last_id + 1;
        let known = self.commands.entry(place).or_default();
        if known.waiting {
            return None;
        }
        known.asked(id, "");
        self.last_id = id;
        Some(id)
    }

    /// The commands question `id` asked for.
    pub fn commands_listed(&mut self, id: u64, found: Result<Vec<WireSlashCommand>, String>) {
        if let Some(known) = self.commands.values_mut().find(|known| known.id == id) {
            known.answered(id, found);
        }
    }

    /// Ask for commands again the next time their list opens: the
    /// connection they came over is gone.
    pub fn forget_commands(&mut self) {
        self.commands.clear();
    }

    /// What `place`'s command list shows.
    pub fn commands(&self, place: WirePlace) -> CommandsShown {
        match self.commands.get(&place) {
            Some(known) if !known.waiting || !known.found.is_empty() => match &known.problem {
                Some(problem) => CommandsShown::Unknown(problem.clone()),
                None => CommandsShown::Listed(known.found.clone()),
            },
            _ => CommandsShown::Asking,
        }
    }
}

/// Which list a character just typed opens, if it is one that does: `@`
/// where a word starts, or `/` at the start of the words. `text` is what
/// the composer holds and `cursor` where the character ends in it, in
/// bytes.
pub fn opened_by(text: &str, cursor: usize) -> Option<ComposerList> {
    let before = text.get(..cursor)?;
    let typed = before.chars().next_back()?;
    let rest = &before[..before.len() - typed.len_utf8()];
    match typed {
        '@' if rest.chars().next_back().is_none_or(char::is_whitespace) => {
            Some(ComposerList::Mentions)
        }
        '/' if rest.is_empty() => Some(ComposerList::Commands),
        _ => None,
    }
}

/// The lists a composer opens over what is typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposerList {
    Mentions,
    Commands,
}

/// The list open over a composer: what is typed after the character that
/// opened it narrows it down.
#[derive(Debug, Clone, PartialEq, Eq)]
struct OpenList {
    of: Selection,
    place: WirePlace,
    list: ComposerList,
    /// Where its character is in the composer's words, in bytes.
    start: usize,
    query: String,
    /// Which of the rows that can be chosen Enter chooses.
    highlighted: usize,
}

/// What an open list shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestions {
    pub list: ComposerList,
    pub rows: Vec<Suggestion>,
    /// The row Enter chooses.
    pub highlighted: Option<usize>,
    /// Said under the rows, or in their place.
    pub note: Option<String>,
}

/// One row of an open list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Suggestion {
    Heading(&'static str),
    Mention(MentionRow),
    Command(WireSlashCommand),
}

/// What a chosen row puts in the composer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chosen {
    /// The words it replaces: what opened the list and what was typed
    /// since, in bytes.
    pub range: Range<usize>,
    pub text: String,
    /// What is shown for `text` there, as one piece; `None` for plain
    /// words.
    pub label: Option<String>,
}

impl ComposerModel {
    /// Composer `of` (in `place`) now holds `text`, its cursor at
    /// `cursor`: open a list, narrow the open one down or close it. The
    /// list whose rows are to be asked for now, if one is.
    pub fn typed(
        &mut self,
        of: Selection,
        place: WirePlace,
        text: &str,
        cursor: usize,
    ) -> Option<ComposerList> {
        if let Some(open) = self.open.as_mut().filter(|open| open.of == of) {
            let sign = match open.list {
                ComposerList::Mentions => '@',
                ComposerList::Commands => '/',
            };
            let query = text
                .get(open.start..cursor)
                .and_then(|typed| typed.strip_prefix(sign))
                .filter(|query| !query.contains(char::is_whitespace));
            if let Some(query) = query {
                if query == open.query {
                    return None;
                }
                open.query = query.to_owned();
                open.highlighted = 0;
                return Some(open.list);
            }
        }
        self.open = None;
        let list = opened_by(text, cursor)?;
        // What was found for another composer is not offered in this one.
        self.files = Found::default();
        self.issues = Found::default();
        self.pulls = Found::default();
        self.open = Some(OpenList {
            of,
            place,
            list,
            start: cursor - 1,
            query: String::new(),
            highlighted: 0,
        });
        Some(list)
    }

    /// What narrows the open list down.
    pub fn typed_query(&self) -> Option<&str> {
        self.open.as_ref().map(|open| open.query.as_str())
    }

    pub fn close_list(&mut self) {
        self.open = None;
    }

    /// The list open over composer `of`, if one is: nothing once a command
    /// typed out is none the agent has (a path, say).
    pub fn suggestions(&self, of: Selection) -> Option<Suggestions> {
        let open = self.open.as_ref().filter(|open| open.of == of)?;
        let (rows, note) = match open.list {
            ComposerList::Mentions => self.mention_rows(&open.query),
            ComposerList::Commands => {
                let (rows, note) = self.command_rows(open);
                if rows.is_empty() && note.is_none() {
                    return None;
                }
                (rows, note)
            }
        };
        let highlighted = choosable(&rows)
            .nth(open.highlighted)
            .or_else(|| choosable(&rows).last());
        Some(Suggestions {
            list: open.list,
            highlighted,
            rows,
            note,
        })
    }

    /// Whether the files for what is typed after composer `of`'s `@` have
    /// not come: nothing can be chosen for it yet.
    pub fn mentions_pending(&self, of: Selection) -> bool {
        self.open.as_ref().is_some_and(|open| {
            open.of == of && open.list == ComposerList::Mentions && !self.files.is_for(&open.query)
        })
    }

    fn mention_rows(&self, query: &str) -> (Vec<Suggestion>, Option<String>) {
        // What was found for an earlier query shows only as far as it
        // matches this one, so Enter never takes something else.
        let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        let matches = |row: &MentionRow| {
            let current = match &row.pick {
                MentionPick::File { .. } => self.files.is_for(query),
                MentionPick::Attach(WireAttachment::PullRequest { .. }) => self.pulls.is_for(query),
                MentionPick::Attach(_) => self.issues.is_for(query),
            };
            let text = format!("{}/{}", row.note, row.label).to_lowercase();
            current || words.iter().all(|word| text.contains(word))
        };
        let rows: Vec<Suggestion> = self
            .mentions()
            .into_iter()
            .map(|section| {
                let rows: Vec<_> = section.rows.into_iter().filter(matches).collect();
                (section.heading, rows)
            })
            .filter(|(_, rows)| !rows.is_empty())
            .flat_map(|(heading, rows)| {
                std::iter::once(Suggestion::Heading(heading))
                    .chain(rows.into_iter().map(Suggestion::Mention))
            })
            .collect();
        // Why issues are missing (the project has no remote, say) is not
        // said over files found every time.
        let note = match self.mention_problem() {
            _ if !rows.is_empty() => None,
            Some(problem) => Some(problem.to_owned()),
            None if self.searching() || !self.files.is_for(query) => Some("Searching…".to_owned()),
            None => Some("Nothing matches".to_owned()),
        };
        (rows, note)
    }

    fn command_rows(&self, open: &OpenList) -> (Vec<Suggestion>, Option<String>) {
        let commands = match self.commands(open.place) {
            CommandsShown::Asking => {
                return (
                    Vec::new(),
                    Some("Asking Claude for its commands…".to_owned()),
                );
            }
            CommandsShown::Unknown(problem) => return (Vec::new(), Some(problem)),
            CommandsShown::Listed(commands) => commands,
        };
        let query = open.query.to_lowercase();
        // The one named so first, then those that start so, then those whose
        // name has it.
        let rank = |command: &WireSlashCommand| {
            let name = command.name.to_lowercase();
            match () {
                () if name == query => Some(0),
                () if name.starts_with(&query) => Some(1),
                () if name.contains(&query) => Some(2),
                () => None,
            }
        };
        let mut found: Vec<(i32, WireSlashCommand)> = commands
            .into_iter()
            .filter_map(|command| Some((rank(&command)?, command)))
            .collect();
        found.sort_by_key(|(rank, _)| *rank);
        let rows = found
            .into_iter()
            .map(|(_, command)| Suggestion::Command(command))
            .collect();
        (rows, None)
    }

    /// Highlight the next row of the list open over composer `of`, or the
    /// one before, going around at the ends. `false` if there is none.
    pub fn highlight_next(&mut self, of: Selection, forward: bool) -> bool {
        let Some(shown) = self.suggestions(of) else {
            return false;
        };
        let count = choosable(&shown.rows).count();
        let Some(open) = self.open.as_mut().filter(|_| count > 0) else {
            return false;
        };
        let at = open.highlighted.min(count - 1);
        open.highlighted = if forward {
            (at + 1) % count
        } else {
            (at + count - 1) % count
        };
        true
    }

    /// Whether what is typed in composer `of` is the highlighted command,
    /// whole.
    pub fn command_typed_out(&self, of: Selection) -> bool {
        let Some(shown) = self.suggestions(of) else {
            return false;
        };
        let row = shown.highlighted.and_then(|row| shown.rows.get(row));
        matches!(row, Some(Suggestion::Command(command))
            if self.typed_query() == Some(command.name.as_str()))
    }

    /// Choose row `row` (or the highlighted one) of the list open over
    /// composer `of`, which closes: what goes in the words for it. An
    /// issue or a pull request is attached too, so the agent reads it.
    pub fn choose(&mut self, of: Selection, row: Option<usize>) -> Option<Chosen> {
        let mut shown = self.suggestions(of)?;
        let row = row.or(shown.highlighted)?;
        if row >= shown.rows.len() {
            return None;
        }
        let picked = shown.rows.swap_remove(row);
        let open = self.open.as_ref()?;
        let range = open.start..open.start + 1 + open.query.len();
        let chosen = match picked {
            Suggestion::Heading(_) => return None,
            Suggestion::Mention(mention) => {
                let (text, label) = mention.pick.token();
                if let MentionPick::Attach(attachment) = mention.pick {
                    self.attach(of, attachment);
                }
                Chosen {
                    range,
                    text,
                    label: Some(label),
                }
            }
            Suggestion::Command(command) => Chosen {
                range,
                text: format!("/{}", command.name),
                label: None,
            },
        };
        self.open = None;
        Some(chosen)
    }
}

/// Where the rows that can be chosen are among `rows`.
fn choosable(rows: &[Suggestion]) -> impl Iterator<Item = usize> + '_ {
    rows.iter()
        .enumerate()
        .filter(|(_, row)| !matches!(row, Suggestion::Heading(_)))
        .map(|(index, _)| index)
}

#[cfg(test)]
mod tests {
    use oneiric_protocol::ThreadId;

    use super::*;

    fn thread(id: u64) -> Selection {
        Selection::Thread(ThreadId::new(id))
    }

    fn file(path: &str) -> WireAttachment {
        WireAttachment::File { path: path.into() }
    }

    #[test]
    fn each_composer_keeps_its_own_attachments_once_each() {
        let mut model = ComposerModel::default();
        model.attach(thread(1), file("src/a.rs"));
        model.attach(thread(1), file("src/a.rs"));
        model.attach(thread(2), attachment_at("C:\\shots\\B.PNG"));
        let chips = model.chips(thread(1));
        assert_eq!(chips.len(), 1);
        assert_eq!(
            (chips[0].label.as_str(), chips[0].kind),
            ("a.rs", ChipKind::File)
        );
        assert_eq!(chips[0].tooltip, "src/a.rs");
        assert_eq!(model.chips(thread(2))[0].kind, ChipKind::Image);
        model.remove(thread(1), chips[0].id);
        assert!(!model.has_attachments(thread(1)));
        assert_eq!(model.take(thread(2)).len(), 1);
        assert!(!model.has_attachments(thread(2)));
    }

    #[test]
    fn a_pasted_image_waits_for_the_daemon_and_goes_if_it_could_not_keep_it() {
        let mut model = ComposerModel::default();
        let id = model.paste_image(thread(1));
        assert!(model.saving(thread(1)));
        assert!(model.chips(thread(1))[0].saving);
        assert!(model.image_saved(id, Some("C:\\images\\1.png".into())));
        assert!(!model.saving(thread(1)));
        assert_eq!(model.chips(thread(1))[0].label, "1.png");
        let lost = model.paste_image(thread(1));
        assert!(model.image_saved(lost, None));
        assert_eq!(model.chips(thread(1)).len(), 1);
        // One taken off before the answer came is not wanted.
        let removed = model.paste_image(thread(1));
        model.remove(thread(1), removed);
        assert!(!model.image_saved(removed, Some("x".into())));
    }

    #[test]
    fn only_the_latest_searchs_answers_are_shown_under_their_headings() {
        let mut model = ComposerModel::default();
        let first = model.search("lim", true);
        let second = model.search("limit", true);
        let id = |search: &MentionSearch| match search {
            MentionSearch::Files { id, .. } | MentionSearch::GitHub { id, .. } => *id,
        };
        let found = |path: &str| {
            Ok(vec![WireFoundFile {
                path: path.into(),
                folder: false,
            }])
        };
        assert!(!model.files_found(id(&first[0]), found("old.rs")));
        assert!(model.files_found(id(&second[0]), found("src/limit.rs")));
        let pull = WireStartPoint::PullRequest {
            number: 13112,
            title: "Limit it".into(),
            branch: "limit".into(),
            from_fork: false,
        };
        assert!(model.points_found(id(&second[2]), Ok(vec![pull])));
        assert!(model.searching(), "issues have not come");
        assert!(model.points_found(id(&second[1]), Err("not signed in".into())));
        assert!(!model.searching());
        assert_eq!(model.mention_problem(), Some("not signed in"));
        let sections = model.mentions();
        let headings: Vec<_> = sections.iter().map(|s| s.heading).collect();
        assert_eq!(headings, ["Files", "Pull requests"]);
        let row = &sections[0].rows[0];
        assert_eq!((row.label.as_str(), row.note.as_str()), ("limit.rs", "src"));
        assert_eq!(
            row.pick.token(),
            ("@src/limit.rs".to_owned(), "limit.rs".to_owned())
        );
        assert_eq!(sections[1].rows[0].pick.token().0, "#13112");
        // With no repository there is nothing on GitHub to ask for.
        assert_eq!(model.search("", false).len(), 1);
    }

    #[test]
    fn a_folders_commands_are_asked_for_once_unless_that_failed() {
        let mut model = ComposerModel::default();
        let id = model.open_commands(WirePlace::Home).unwrap();
        assert_eq!(model.commands(WirePlace::Home), CommandsShown::Asking);
        assert_eq!(model.open_commands(WirePlace::Home), None);
        model.commands_listed(id, Err("no claude".into()));
        assert_eq!(
            model.commands(WirePlace::Home),
            CommandsShown::Unknown("no claude".into())
        );
        let again = model.open_commands(WirePlace::Home).unwrap();
        model.commands_listed(again, Ok(Vec::new()));
        assert_eq!(
            model.commands(WirePlace::Home),
            CommandsShown::Listed(Vec::new())
        );
    }

    /// The list asks each time it opens, so a new skill shows; what it had
    /// shows until then.
    #[test]
    fn a_command_list_opened_again_keeps_what_it_had_until_the_answer() {
        let mut model = ComposerModel::default();
        let id = model.open_commands(WirePlace::Home).unwrap();
        model.commands_listed(id, Ok(vec![command("review")]));
        let again = model.open_commands(WirePlace::Home).unwrap();
        let listed = |names: &[&str]| {
            CommandsShown::Listed(names.iter().map(|name| command(name)).collect())
        };
        assert_eq!(model.commands(WirePlace::Home), listed(&["review"]));
        model.commands_listed(again, Ok(vec![command("review"), command("new")]));
        assert_eq!(model.commands(WirePlace::Home), listed(&["review", "new"]));
    }

    /// A command typed whole goes before one that only starts so.
    #[test]
    fn a_command_typed_whole_is_the_one_chosen() {
        let mut model = ComposerModel::default();
        let of = thread(1);
        let id = model.open_commands(WirePlace::Home).unwrap();
        model.commands_listed(id, Ok(["code-review", "code"].map(command).to_vec()));
        type_in(&mut model, of, "/code");
        assert!(model.command_typed_out(of));
    }

    /// What was found for an earlier query is not chosen for this one.
    #[test]
    fn rows_of_an_earlier_search_show_only_if_they_match() {
        let mut model = ComposerModel::default();
        let of = thread(1);
        type_in(&mut model, of, "@");
        let asked = model.search("", false);
        let MentionSearch::Files { id, .. } = &asked[0] else {
            panic!("files");
        };
        // A repository inside this one, its name not ASCII.
        let found =
            [("źródła/", true), ("src/limit.rs", false)].map(|(path, folder)| WireFoundFile {
                path: path.into(),
                folder,
            });
        model.files_found(*id, Ok(found.into()));
        assert_eq!(model.suggestions(of).unwrap().highlighted, Some(1));
        assert!(!model.mentions_pending(of));
        type_in(&mut model, of, "@README.md");
        assert!(model.mentions_pending(of));
        let shown = model.suggestions(of).unwrap();
        assert_eq!((shown.highlighted, shown.rows.len()), (None, 0));
        assert_eq!(model.choose(of, None), None);
        type_in(&mut model, of, "@limit");
        assert_eq!(model.choose(of, None).unwrap().text, "@src/limit.rs");
    }

    #[test]
    fn files_go_with_a_drafts_words_and_another_projects_issues_do_not() {
        let mut model = ComposerModel::default();
        let issue = WireAttachment::Issue {
            number: 7,
            title: "Theirs".into(),
        };
        model.attach(thread(1), file("C:/a.txt"));
        model.attach(thread(1), issue);
        model.carry(thread(1), thread(2));
        assert_eq!(model.take(thread(2)), [file("C:/a.txt")]);
        assert!(!model.has_attachments(thread(1)));
    }

    #[test]
    fn a_list_opens_where_its_character_means_something() {
        let opened = |text: &str| opened_by(text, text.len());
        assert_eq!(opened("@"), Some(ComposerList::Mentions));
        assert_eq!(opened("see @"), Some(ComposerList::Mentions));
        assert_eq!(opened("me@"), None);
        assert_eq!(opened("/"), Some(ComposerList::Commands));
        assert_eq!(opened("and/"), None);
        assert_eq!(opened("a /"), None);
        assert_eq!(opened(""), None);
        // Typed in the middle of what is there.
        assert_eq!(opened_by("see @ too", 5), Some(ComposerList::Mentions));
    }

    /// Type `text` a character at a time into `of`'s composer.
    fn type_in(model: &mut ComposerModel, of: Selection, text: &str) {
        for (at, typed) in text.char_indices() {
            let end = at + typed.len_utf8();
            model.typed(of, WirePlace::Home, &text[..end], end);
        }
    }

    fn command(name: &str) -> WireSlashCommand {
        WireSlashCommand {
            name: name.into(),
            description: String::new(),
            argument_hint: None,
            origin: WireCommandOrigin::Project,
        }
    }

    #[test]
    fn typing_after_a_slash_narrows_the_commands_and_enter_chooses_one() {
        let mut model = ComposerModel::default();
        let of = thread(1);
        assert_eq!(
            model.typed(of, WirePlace::Home, "/", 1),
            Some(ComposerList::Commands)
        );
        let id = model.open_commands(WirePlace::Home).unwrap();
        assert!(model.suggestions(of).unwrap().note.is_some(), "asking");
        assert!(!model.highlight_next(of, true));
        let names = ["compact", "code-review", "review"].map(command).to_vec();
        model.commands_listed(id, Ok(names));
        type_in(&mut model, of, "/rev");
        let shown = model.suggestions(of).unwrap();
        // The one whose name starts so goes first.
        assert_eq!(
            shown.rows,
            ["review", "code-review"].map(|name| Suggestion::Command(command(name)))
        );
        assert_eq!(shown.highlighted, Some(0));
        assert!(model.highlight_next(of, false), "around to the last");
        assert_eq!(model.suggestions(of).unwrap().highlighted, Some(1));
        assert!(model.suggestions(thread(2)).is_none(), "another's composer");
        assert_eq!(
            model.choose(of, None),
            Some(Chosen {
                range: 0..4,
                text: "/code-review".into(),
                label: None,
            })
        );
        assert!(model.suggestions(of).is_none());
        // A path is no command: nothing is in Enter's way.
        type_in(&mut model, of, "/usr");
        assert!(model.suggestions(of).is_none());
        // A space ends the command.
        type_in(&mut model, of, "/review it");
        assert!(model.typed_query().is_none());
    }

    #[test]
    fn a_mentioned_file_goes_in_the_words_and_an_issue_is_attached_too() {
        let mut model = ComposerModel::default();
        let of = thread(1);
        type_in(&mut model, of, "fix @lim");
        let asked = model.search("lim", true);
        assert_eq!(
            model.suggestions(of).unwrap().note.as_deref(),
            Some("Searching…")
        );
        let MentionSearch::Files { id, .. } = &asked[0] else {
            panic!("files first");
        };
        let file = WireFoundFile {
            path: "src/limit.rs".into(),
            folder: false,
        };
        model.files_found(*id, Ok(vec![file]));
        let MentionSearch::GitHub { id, .. } = &asked[1] else {
            panic!("then issues");
        };
        let issue = WireStartPoint::Issue {
            number: 41812,
            title: "Limit".into(),
            branch: "limit".into(),
        };
        model.points_found(*id, Ok(vec![issue]));
        let shown = model.suggestions(of).unwrap();
        assert_eq!(shown.rows[0], Suggestion::Heading("Files"));
        assert_eq!(shown.highlighted, Some(1), "never a heading");
        assert_eq!(model.clone().choose(of, Some(0)), None);
        let mut other = model.clone();
        let chosen = other.choose(of, None).unwrap();
        assert_eq!(
            (chosen.range, chosen.text.as_str()),
            (4..8, "@src/limit.rs")
        );
        assert!(!other.has_attachments(of));
        let chosen = model.choose(of, Some(3)).unwrap();
        assert_eq!(chosen.text, "#41812");
        assert_eq!(model.chips(of)[0].label, "#41812 Limit");
    }

    #[test]
    fn a_path_with_spaces_is_mentioned_in_quotes() {
        assert_eq!(mention("docs/how to.md"), "@\"docs/how to.md\"");
        assert_eq!(mention("src/a-b_c.rs"), "@src/a-b_c.rs");
    }
}
