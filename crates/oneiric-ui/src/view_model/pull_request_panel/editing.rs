//! Changing the open pull request (ADR 0023): text written in place (its
//! description, a reply, a line comment, a review's summary), and its
//! details, each picked from a list.
//!
//! One place is written in at a time, in one text field the view moves
//! there ([`PullRequestPanel::follow_editor`]); what was being written
//! elsewhere is kept for when that is opened again. A place closes once a
//! read shows what GitHub took.

use std::collections::{BTreeMap, BTreeSet};

use oneiric_protocol::pull_requests::{
    WireDetailField, WireDetailOptions, WireGithubRepository, WirePullRequestAction,
};

use serde::{Deserialize, Serialize};

use super::{PullRequestKey, PullRequestPanel, PullRequestRequest, label_tone};
use crate::view_model::unsent::{UnsentComment, UnsentEdit};
use crate::view_model::{CommandOutcome, Tone};

/// Where text is being written in the open pull request, besides the
/// comment box.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EditTarget {
    Description,
    /// An answer to the review thread with this id.
    Reply(String),
    /// A comment on the lines picked in the file at this path.
    Lines(String),
    /// The user's own review comment with this id, not yet submitted.
    ReviewComment(String),
    /// What the user's review says as a whole.
    Summary,
}

/// The field where text is written, and its buttons.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorBox {
    pub target: EditTarget,
    /// "Comment on lines 12–14", over the field.
    pub title: Option<String>,
    pub placeholder: &'static str,
    /// The main button, or what it is doing.
    pub save: &'static str,
    /// The other way to send it: "Comment now".
    pub also: Option<&'static str>,
    /// It is on its way: neither the text nor the buttons can be used.
    pub busy: bool,
    /// Something else is being done to the pull request: it can be written,
    /// and sent once that is done.
    pub waits: bool,
}

/// Text written somewhere, with what was there when it was begun.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Draft {
    text: String,
    origin: String,
}

/// The text field that moves between the places text is written.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Editor {
    /// Where it is, and what was there when its text was begun.
    on: Option<((PullRequestKey, EditTarget), String)>,
    drafts: BTreeMap<(PullRequestKey, EditTarget), Draft>,
}

impl Editor {
    fn forget(&mut self, key: PullRequestKey, target: &EditTarget) {
        let place = (key, target.clone());
        self.drafts.remove(&place);
        if self.on.as_ref().is_some_and(|(on, _)| *on == place) {
            self.on = None;
        }
    }
}

/// A detail's list, while it is open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Picker {
    field: WireDetailField,
    id: u64,
    options: Option<Result<WireDetailOptions, String>>,
    picked: BTreeSet<String>,
}

/// What an open list shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickerView {
    pub field: WireDetailField,
    pub placeholder: &'static str,
    pub body: PickerBody,
    /// "The first 100 are listed", when there are more.
    pub note: Option<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickerBody {
    Loading,
    /// Why there is no list.
    Problem(String),
    Options(Vec<PickerOption>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickerOption {
    pub id: String,
    pub name: String,
    pub detail: Option<String>,
    /// A label's dot, grey without a tone; `None` for what has none.
    pub dot: Option<Option<Tone>>,
    pub chosen: bool,
}

/// Asks the daemon what a detail can be set to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptionsRequest {
    pub id: u64,
    pub key: PullRequestKey,
    pub repository: WireGithubRepository,
    pub field: WireDetailField,
}

impl PullRequestPanel {
    /// Where text is being written, if anywhere.
    pub fn editing(&self) -> Option<&EditTarget> {
        self.editing.as_ref()
    }

    /// Write at `target`: what was being written elsewhere is kept.
    pub fn edit(&mut self, target: EditTarget) {
        if self.read().is_none() {
            return;
        }
        if !matches!(target, EditTarget::Lines(_)) {
            self.selection = None;
        }
        self.editing = Some(target);
    }

    /// Stop writing, and throw what was written there away.
    pub fn cancel_edit(&mut self) {
        let (Some(key), Some(target)) = (self.open_key(), self.editing.take()) else {
            return;
        };
        self.selection = None;
        self.acts.editor.forget(key, &target);
    }

    /// Close `target` of pull request `key`: GitHub has what was written.
    pub(super) fn finish_edit(&mut self, key: PullRequestKey, target: &EditTarget) {
        self.acts.editor.forget(key, target);
        if self.open_key() == Some(key) && self.editing.as_ref() == Some(target) {
            self.editing = None;
            self.selection = None;
        }
    }

    /// Keep the text field, which holds `text`, where text is being
    /// written: what it should hold instead, if anything.
    pub fn follow_editor(&mut self, text: &str) -> Option<String> {
        let open = self
            .open_key()
            .and_then(|key| Some((key, self.editing.clone()?)));
        let on = self.acts.editor.on.as_ref().map(|(on, _)| on);
        if on == open.as_ref() {
            return None;
        }
        if let Some((was, origin)) = self.acts.editor.on.take()
            && text != origin
        {
            let draft = Draft {
                text: text.to_owned(),
                origin,
            };
            self.acts.editor.drafts.insert(was, draft);
        }
        let place = open?;
        let draft = self.acts.editor.drafts.remove(&place).unwrap_or_else(|| {
            let origin = self.origin(&place.1);
            Draft {
                text: origin.clone(),
                origin,
            }
        });
        self.acts.editor.on = Some((place, draft.origin));
        Some(draft.text)
    }

    /// What is written in place and not sent, the field holding `text`.
    pub fn unsent_edits(&self, text: &str) -> Vec<UnsentEdit> {
        let editor = &self.acts.editor;
        let open = editor.on.as_ref().filter(|(_, origin)| text != origin);
        let open = open.map(|(place, origin)| (place, text, origin));
        let kept = editor
            .drafts
            .iter()
            .map(|(place, draft)| (place, draft.text.as_str(), &draft.origin));
        open.into_iter()
            .chain(kept)
            .map(|((key, target), text, origin)| UnsentEdit {
                thread_id: key.0,
                number: key.1,
                target: target.clone(),
                text: text.to_owned(),
                origin: origin.clone(),
            })
            .collect()
    }

    /// Keep `comments` and `edits` for when their pull requests are opened.
    pub fn restore_unsent(&mut self, comments: &[UnsentComment], edits: &[UnsentEdit]) {
        let comments = comments
            .iter()
            .map(|comment| ((comment.thread_id, comment.number), comment.text.clone()));
        self.acts.drafts.extend(comments);
        let edits = edits.iter().map(|edit| {
            let place = ((edit.thread_id, edit.number), edit.target.clone());
            let draft = Draft {
                text: edit.text.clone(),
                origin: edit.origin.clone(),
            };
            (place, draft)
        });
        self.acts.editor.drafts.extend(edits);
    }

    /// What is at `target` before anything is written there.
    fn origin(&self, target: &EditTarget) -> String {
        let Some(pull) = self.read() else {
            return String::new();
        };
        let text = match target {
            EditTarget::Description => &pull.body,
            EditTarget::ReviewComment(id) => {
                let comment = pull
                    .threads
                    .iter()
                    .flat_map(|thread| &thread.comments)
                    .find(|comment| comment.id == *id);
                match comment {
                    Some(comment) => &comment.body,
                    None => return String::new(),
                }
            }
            EditTarget::Reply(_) | EditTarget::Lines(_) | EditTarget::Summary => {
                return String::new();
            }
        };
        // As the field keeps it.
        text.replace("\r\n", "\n")
    }

    /// The field at `target`, if it is where text is being written.
    pub(super) fn editor_at(&self, target: &EditTarget) -> Option<EditorBox> {
        if self.editing.as_ref() != Some(target) {
            return None;
        }
        let busy = self.running_edit() == Some(target);
        let waits = !busy && self.running().is_some();
        let reviewing = self.read()?.pending_review.is_some();
        let (placeholder, save, also) = match target {
            EditTarget::Description => ("Describe the change", "Save", None),
            EditTarget::Reply(_) => ("Reply", "Reply", None),
            EditTarget::Lines(_) if reviewing => ("Leave a comment", "Add to review", None),
            EditTarget::Lines(_) => ("Leave a comment", "Start a review", Some("Comment now")),
            EditTarget::ReviewComment(_) => ("Leave a comment", "Save", None),
            EditTarget::Summary => ("Sum up your review", "", None),
        };
        Some(EditorBox {
            target: target.clone(),
            title: match target {
                EditTarget::Lines(_) => self.selection_title(),
                _ => None,
            },
            placeholder,
            save: if busy { "Sending…" } else { save },
            also,
            busy,
            waits,
        })
    }

    /// Send `text`, written where text is being written; `also` the other
    /// way ([`EditorBox::also`]). A description left as it was is only
    /// closed.
    pub fn submit_edit(&mut self, text: &str, also: bool) -> Option<PullRequestRequest> {
        let target = self.editing.clone()?;
        let body = text.trim().to_owned();
        let action = match &target {
            EditTarget::Description => {
                let origin = self.acts.editor.on.as_ref()?.1.clone();
                if text == origin {
                    self.cancel_edit();
                    return None;
                }
                WirePullRequestAction::Describe {
                    body: text.to_owned(),
                    was: origin,
                }
            }
            _ if body.is_empty() => return None,
            EditTarget::Reply(thread) => WirePullRequestAction::Reply {
                thread: thread.clone(),
                body,
            },
            EditTarget::Lines(_) => WirePullRequestAction::CommentOnLines {
                lines: self.selected_lines()?,
                body,
                head_oid: self.diffs.as_ref()?.1.head_oid.clone(),
                in_review: !also || self.read()?.pending_review.is_some(),
            },
            EditTarget::ReviewComment(comment) => WirePullRequestAction::EditReviewComment {
                comment: comment.clone(),
                body,
            },
            // The review bar's buttons submit it.
            EditTarget::Summary => return None,
        };
        self.start(action, Some(target))
    }

    /// What the user's review says as a whole: `text`, which the field
    /// holds, if it is there, else what was written before.
    pub(super) fn summary(&self, text: &str) -> String {
        if self.editing == Some(EditTarget::Summary) {
            return text.trim().to_owned();
        }
        self.open_key()
            .and_then(|key| self.acts.editor.drafts.get(&(key, EditTarget::Summary)))
            .map_or_else(String::new, |draft| draft.text.trim().to_owned())
    }

    /// Resolve review thread `thread`, or open it again.
    pub fn resolve(&mut self, thread: &str, resolved: bool) -> Option<PullRequestRequest> {
        self.start(
            WirePullRequestAction::Resolve {
                thread: thread.to_owned(),
                resolved,
            },
            None,
        )
    }

    pub fn delete_review_comment(&mut self, comment: &str) -> Option<PullRequestRequest> {
        self.start(
            WirePullRequestAction::DeleteReviewComment {
                comment: comment.to_owned(),
            },
            Some(EditTarget::ReviewComment(comment.to_owned())),
        )
    }

    /// The comment box's text with `body` quoted after what it holds: how
    /// a comment that has no thread is answered on GitHub.
    pub fn quote(&self, body: &str, held: &str) -> String {
        let quoted: String = body
            .trim()
            .lines()
            .map(|line| format!("> {line}").trim_end().to_owned() + "\n")
            .collect();
        let held = held.trim_end();
        if held.is_empty() {
            format!("{quoted}\n")
        } else {
            format!("{held}\n\n{quoted}\n")
        }
    }

    // The details' lists.

    /// Whether `field` has to wait: while something is being done to the
    /// pull request, and for the issues also while its description is being
    /// written, which linking one changes on GitHub.
    pub(super) fn is_locked(&self, field: WireDetailField) -> bool {
        let describing = || {
            self.editing == Some(EditTarget::Description)
                || self.open_key().is_some_and(|key| {
                    let place = (key, EditTarget::Description);
                    self.acts.editor.drafts.contains_key(&place)
                })
        };
        self.running().is_some() || (field == WireDetailField::Issues && describing())
    }

    /// Open `field`'s list: what to ask the daemon for it. `None` while
    /// it has to wait.
    pub fn open_picker(&mut self, field: WireDetailField) -> Option<OptionsRequest> {
        let key = self.open_key()?;
        let repository = self.read()?.repository.clone();
        if self.is_locked(field) {
            return None;
        }
        let id = self.acts.next_id();
        self.picker = Some(Picker {
            field,
            id,
            options: None,
            picked: BTreeSet::new(),
        });
        Some(OptionsRequest {
            id,
            key,
            repository,
            field,
        })
    }

    /// The options asked for as `id` came, or why they did not: whether
    /// they are those of the list that is open.
    pub fn set_options(
        &mut self,
        id: u64,
        options: Result<WireDetailOptions, CommandOutcome>,
    ) -> bool {
        let Some(picker) = self.picker.as_mut().filter(|picker| picker.id == id) else {
            return false;
        };
        if let Ok(options) = &options {
            picker.picked = options
                .options
                .iter()
                .filter(|option| option.chosen)
                .map(|option| option.id.clone())
                .collect();
        }
        picker.options =
            Some(options.map_err(|outcome| super::problem_of(outcome).unwrap_or_default()));
        true
    }

    /// The list that is open.
    pub fn picker(&self) -> Option<PickerView> {
        let picker = self.picker.as_ref()?;
        let (body, more) = match &picker.options {
            None => (PickerBody::Loading, false),
            Some(Err(problem)) => (PickerBody::Problem(problem.clone()), false),
            Some(Ok(offered)) => {
                let options = offered
                    .options
                    .iter()
                    .map(|option| PickerOption {
                        id: option.id.clone(),
                        name: option.name.clone(),
                        detail: option.detail.clone(),
                        dot: option.color.as_deref().map(label_tone),
                        chosen: picker.picked.contains(&option.id),
                    })
                    .collect();
                (PickerBody::Options(options), offered.more)
            }
        };
        Some(PickerView {
            field: picker.field,
            placeholder: match picker.field {
                WireDetailField::Reviewers | WireDetailField::Assignees => "Find a person",
                WireDetailField::Labels => "Find a label",
                WireDetailField::Milestone => "Find a milestone",
                WireDetailField::Issues => "Find an open issue",
            },
            body,
            note: more.then_some("Only the first 100 are listed."),
        })
    }

    /// Pick option `id`, or take it back; whether that settles it, as one
    /// milestone does.
    pub fn pick(&mut self, id: &str) -> bool {
        let Some(picker) = &mut self.picker else {
            return false;
        };
        let single = picker.field == WireDetailField::Milestone;
        if !picker.picked.remove(id) {
            if single {
                picker.picked.clear();
            }
            picker.picked.insert(id.to_owned());
        }
        single
    }

    /// Close the list: what to ask of the daemon if what is picked changed.
    pub fn close_picker(&mut self) -> Option<PullRequestRequest> {
        let picker = self.picker.take()?;
        let Some(Ok(offered)) = picker.options else {
            return None;
        };
        let mut add = Vec::new();
        let mut remove = Vec::new();
        for option in offered.options {
            match (option.chosen, picker.picked.contains(&option.id)) {
                (false, true) => add.push(option.id),
                (true, false) => remove.push(option.id),
                _ => {}
            }
        }
        if add.is_empty() && remove.is_empty() {
            return None;
        }
        self.start(
            WirePullRequestAction::SetDetails {
                field: picker.field,
                add,
                remove,
            },
            None,
        )
    }
}

#[cfg(test)]
mod tests {
    use oneiric_protocol::ThreadId;
    use oneiric_protocol::pull_requests::WireDetailOption;

    use super::super::fixtures::fixture_open;
    use super::*;

    const NOW: u64 = 1_800_000_000_000;
    const THREAD: ThreadId = ThreadId::new(1);
    const KEY: PullRequestKey = (THREAD, 31);

    /// Its description goes out with the one it was begun from, so an
    /// agent's newer one is not lost, and closes once a read shows it.
    #[test]
    fn a_description_is_sent_with_what_it_replaces() {
        let mut panel = fixture_open(THREAD, NOW);
        panel.edit(EditTarget::Description);
        let was = panel.follow_editor("").unwrap();
        assert!(was.starts_with("## Summary"));
        assert_eq!(panel.submit_edit(&was, false), None, "nothing changed");
        assert_eq!(panel.editing(), None);

        panel.edit(EditTarget::Description);
        panel.follow_editor("").unwrap();
        let request = panel.submit_edit("New", false).unwrap();
        assert_eq!(
            request.action,
            WirePullRequestAction::Describe {
                body: "New".into(),
                was
            }
        );
        assert!(panel.editor_at(&EditTarget::Description).unwrap().busy);
        panel.acted(KEY, request.id, CommandOutcome::Accepted);
        assert!(panel.editing().is_some(), "until it is read again");
        let view = fixture_open(THREAD, NOW).view.unwrap().1;
        panel.set_view(THREAD, 31, view);
        assert_eq!(panel.editing(), None);
    }

    #[test]
    fn what_was_being_written_is_kept_until_it_is_cancelled() {
        let reply = |id: &str| EditTarget::Reply(id.into());
        let mut panel = fixture_open(THREAD, NOW);
        panel.edit(reply("T1"));
        assert_eq!(panel.follow_editor("").as_deref(), Some(""));
        assert_eq!(panel.follow_editor("Half"), None, "it stays there");
        panel.edit(reply("T2"));
        assert_eq!(panel.follow_editor("Half").as_deref(), Some(""));
        panel.back();
        assert_eq!(panel.follow_editor("Other"), None);
        panel.open(31);
        panel.set_view(THREAD, 31, fixture_open(THREAD, NOW).view.unwrap().1);
        panel.edit(reply("T1"));
        assert_eq!(panel.follow_editor("Other").as_deref(), Some("Half"));
        panel.cancel_edit();
        assert_eq!(panel.follow_editor("Half"), None);
        panel.edit(reply("T1"));
        assert_eq!(panel.follow_editor("Half").as_deref(), Some(""));
        assert_eq!(panel.submit_edit(" \n", false), None, "blank");
    }

    #[test]
    fn a_failed_reply_stays_to_try_again() {
        let mut panel = fixture_open(THREAD, NOW);
        panel.edit(EditTarget::Reply("T1".into()));
        panel.follow_editor("");
        let request = panel.submit_edit("Done", false).unwrap();
        panel.acted(KEY, request.id, CommandOutcome::Failed("offline".into()));
        assert_eq!(panel.action_problem(), Some("offline"));
        assert_eq!(panel.follow_editor("Done"), None);
        assert!(
            !panel
                .editor_at(&EditTarget::Reply("T1".into()))
                .unwrap()
                .busy
        );
    }

    #[test]
    fn a_comment_without_a_thread_is_answered_by_quoting_it() {
        let panel = fixture_open(THREAD, NOW);
        assert_eq!(panel.quote("One\n\ntwo\n", ""), "> One\n>\n> two\n\n");
        assert_eq!(panel.quote("One", "Hi\n"), "Hi\n\n> One\n\n");
    }

    fn offered() -> WireDetailOptions {
        let option = |id: &str, chosen| WireDetailOption {
            id: id.into(),
            name: id.into(),
            detail: None,
            color: Some("d73a4a".into()),
            chosen,
        };
        WireDetailOptions {
            options: vec![
                option("db", true),
                option("bug", false),
                option("ui", false),
            ],
            more: false,
        }
    }

    #[test]
    fn closing_a_list_sends_what_changed_in_it() {
        let mut panel = fixture_open(THREAD, NOW);
        let asked = panel.open_picker(WireDetailField::Labels).unwrap();
        assert_eq!(panel.picker().unwrap().body, PickerBody::Loading);
        assert!(!panel.set_options(asked.id + 1, Ok(offered())));
        assert_eq!(
            panel.picker().unwrap().body,
            PickerBody::Loading,
            "another's"
        );
        assert!(panel.set_options(asked.id, Ok(offered())));
        let PickerBody::Options(options) = panel.picker().unwrap().body else {
            panic!("expected options");
        };
        assert_eq!(options[0].dot, Some(Some(Tone::Error)));
        assert!(!panel.pick("bug") && !panel.pick("db") && !panel.pick("ui"));
        panel.pick("ui");
        assert_eq!(
            panel.close_picker().unwrap().action,
            WirePullRequestAction::SetDetails {
                field: WireDetailField::Labels,
                add: vec!["bug".into()],
                remove: vec!["db".into()],
            }
        );
        assert_eq!(
            panel.open_picker(WireDetailField::Labels),
            None,
            "one at a time"
        );
    }

    /// Linking an issue edits the description on GitHub, which one being
    /// written here would then no longer replace.
    #[test]
    fn issues_wait_for_the_description_being_written() {
        let mut panel = fixture_open(THREAD, NOW);
        assert!(!panel.is_locked(WireDetailField::Issues));
        panel.edit(EditTarget::Description);
        panel.follow_editor("");
        assert!(panel.is_locked(WireDetailField::Issues));
        assert!(!panel.is_locked(WireDetailField::Labels));
        panel.edit(EditTarget::Reply("T1".into()));
        panel.follow_editor("Half");
        assert_eq!(panel.open_picker(WireDetailField::Issues), None, "kept");
        panel.edit(EditTarget::Description);
        panel.follow_editor("");
        panel.cancel_edit();
        panel.follow_editor("Half");
        assert!(panel.open_picker(WireDetailField::Issues).is_some());
    }

    /// Text can be written while something else is on its way, and waits to
    /// be sent.
    #[test]
    fn a_reply_waits_for_what_is_being_done() {
        let mut panel = fixture_open(THREAD, NOW);
        assert!(panel.resolve("PRRT_2", true).is_some());
        panel.edit(EditTarget::Reply("PRRT_1".into()));
        let editor = panel
            .editor_at(&EditTarget::Reply("PRRT_1".into()))
            .unwrap();
        assert!(editor.waits && !editor.busy);
        assert!(panel.is_locked(WireDetailField::Labels));
    }

    #[test]
    fn a_milestone_is_one_or_none() {
        let mut panel = fixture_open(THREAD, NOW);
        let asked = panel.open_picker(WireDetailField::Milestone).unwrap();
        panel.set_options(asked.id, Ok(offered()));
        assert!(panel.pick("ui"));
        assert_eq!(
            panel.close_picker().unwrap().action,
            WirePullRequestAction::SetDetails {
                field: WireDetailField::Milestone,
                add: vec!["ui".into()],
                remove: vec!["db".into()],
            }
        );
        let mut panel = fixture_open(THREAD, NOW);
        let asked = panel.open_picker(WireDetailField::Milestone).unwrap();
        panel.set_options(asked.id, Err(CommandOutcome::Failed("offline".into())));
        assert_eq!(
            panel.picker().unwrap().body,
            PickerBody::Problem("offline".into())
        );
        assert_eq!(panel.close_picker(), None);
    }
}
