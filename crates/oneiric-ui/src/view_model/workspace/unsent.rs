//! What was written and not sent ([`Unsent`]): gathered before the app
//! starts again in a new version, and put back once the daemon has sent the
//! rows it belongs to.

use super::git::CommitBoxState;
use super::{Group, Selection, WorkspaceModel};
use crate::view_model::start_from::StartPick;
use crate::view_model::unsent::{Typed, Unsent, UnsentCommit, UnsentDraft, UnsentMessage};

impl WorkspaceModel {
    /// Everything not sent, the view's fields holding `typed`.
    pub fn unsent(&self, typed: Typed) -> Unsent {
        let messages = self.threads.iter().filter_map(|thread| {
            let message = UnsentMessage {
                thread_id: thread.id,
                text: typed.messages.get(&thread.id).cloned().unwrap_or_default(),
                attachments: self.composer.attachments(Selection::Thread(thread.id)),
                excerpts: self.terminals.attached(thread.id).to_vec(),
            };
            let written = !message.text.is_empty()
                || !message.attachments.is_empty()
                || !message.excerpts.is_empty();
            written.then_some(message)
        });
        let commit = self
            .commit_box
            .thread_id()
            .filter(|_| !typed.commit.is_empty());
        Unsent {
            open: self.selected_thread(),
            messages: messages.collect(),
            commit: commit.map(|thread_id| UnsentCommit {
                thread_id,
                message: typed.commit,
            }),
            comments: self.pull_request_panel.unsent_comments(&typed.comment),
            edits: self.pull_request_panel.unsent_edits(&typed.edit),
            draft: self.unsent_draft(typed.draft),
        }
    }

    /// The new thread being written. While a thread is shown only its words
    /// and files are kept, as they are when the user comes back to it.
    fn unsent_draft(&self, text: String) -> UnsentDraft {
        let Some(of @ Selection::Draft(group)) = self.last_draft else {
            return UnsentDraft {
                text,
                ..UnsentDraft::default()
            };
        };
        let draft = UnsentDraft {
            project_id: group.project_id(),
            text,
            attachments: self.composer.attachments(of),
            ..UnsentDraft::default()
        };
        if self.selection != of {
            return draft;
        }
        UnsentDraft {
            in_terminal: self.draft_in_terminal,
            worktree: self.draft_worktree,
            base: self.start.base().map(str::to_owned),
            issue: self.start.issue().cloned(),
            model: self.draft_model.clone(),
            effort: self.draft_effort.clone(),
            permission_mode: self.draft_mode,
            ..draft
        }
    }

    /// Put back all of `unsent` but the words, which are the view's, and
    /// show what was shown. What belongs to a thread that is gone is
    /// dropped; a draft in a project that is gone is one in no project.
    pub fn restore_unsent(&mut self, unsent: &Unsent) {
        let draft = &unsent.draft;
        let of = Selection::Draft(Group::of(draft.project_id));
        self.show_draft(Group::of(draft.project_id));
        self.composer.put_back(of, draft.attachments.clone());
        self.draft_in_terminal = draft.in_terminal;
        self.draft_worktree = draft.worktree;
        self.draft_model.clone_from(&draft.model);
        self.draft_effort.clone_from(&draft.effort);
        self.draft_mode = draft.permission_mode;
        if let Some(base) = &draft.base {
            self.start.pick(StartPick::Base(base.clone()));
        }
        if let Some(issue) = &draft.issue {
            self.start.pick(StartPick::Issue(issue.clone()));
        }
        self.rebuild();
        for message in &unsent.messages {
            let thread_id = message.thread_id;
            if self.thread(thread_id).is_none() {
                continue;
            }
            self.composer
                .put_back(Selection::Thread(thread_id), message.attachments.clone());
            for excerpt in &message.excerpts {
                self.terminals.attach(thread_id, excerpt.clone());
            }
        }
        if let Some(commit) = &unsent.commit {
            self.commit_box = CommitBoxState::holding(commit.thread_id);
        }
        self.pull_request_panel
            .restore_unsent(&unsent.comments, &unsent.edits);
        if let Some(open) = unsent.open {
            self.select_thread(open);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use oneiric_protocol::composer::WireAttachment;
    use oneiric_protocol::start::WireIssueRef;
    use oneiric_protocol::{ProjectId, ThreadId, WirePermissionMode};

    use super::*;
    use crate::view_model::pull_request_panel::editing::EditTarget;
    use crate::view_model::pull_request_panel::fixtures;
    use crate::view_model::terminals::Excerpt;

    const NOW: u64 = 1_700_000_000_000;

    /// `unsent` as the next version reads it.
    fn reread(unsent: &Unsent) -> Unsent {
        serde_json::from_str(&serde_json::to_string(unsent).unwrap()).unwrap()
    }

    fn file(path: &str) -> WireAttachment {
        WireAttachment::File { path: path.into() }
    }

    /// Restored in a window that just opened, all of it is there again.
    #[test]
    fn a_new_thread_keeps_what_was_chosen_for_it() {
        let mut model = WorkspaceModel::fixture_with_projects();
        let group = Group::Project(ProjectId::new(1));
        model.start_draft(group);
        model.set_draft_worktree(true);
        model.pick_start(StartPick::Base("origin/next".into()));
        model.pick_start(StartPick::Issue(WireIssueRef {
            number: 7,
            title: "Emoji".into(),
        }));
        model.choose_model("opus");
        model.choose_mode(WirePermissionMode::Plan);
        let of = model.selection();
        model.composer_mut().attach(of, file("a.rs"));
        let unsent = model.unsent(Typed {
            draft: "Fix it".into(),
            ..Typed::default()
        });
        assert_eq!(unsent.open, None);

        let mut again = WorkspaceModel::fixture_with_projects();
        again.restore_unsent(&reread(&unsent));
        assert_eq!(again.selection(), Selection::Draft(group));
        let typed = Typed {
            draft: "Fix it".into(),
            ..Typed::default()
        };
        assert_eq!(again.unsent(typed), unsent);
        assert_eq!(unsent.draft.permission_mode, Some(WirePermissionMode::Plan));
        assert_eq!(unsent.draft.base.as_deref(), Some("origin/next"));
        assert_eq!(unsent.draft.attachments, [file("a.rs")]);
    }

    #[test]
    fn messages_commits_and_comments_go_back_where_they_were() {
        let thread_id = ThreadId::new(2);
        let mut model = WorkspaceModel::fixture_with_projects();
        model.select_thread(thread_id);
        let excerpt = Excerpt {
            command: Some("pnpm lint".into()),
            exit_code: Some(1),
            output: "bad".into(),
        };
        model.terminals.attach(thread_id, excerpt);
        model.commit_box_clears();
        *model.pull_request_boxes() = fixtures::fixture_open(thread_id, NOW);
        let reply = EditTarget::Reply("T1".into());
        model.pull_request_boxes().follow_box("");
        model.pull_request_boxes().edit(reply);
        model.pull_request_boxes().follow_editor("");
        let typed = || Typed {
            messages: HashMap::from([(thread_id, "Go on".into())]),
            commit: "Add x".into(),
            comment: "Looks".into(),
            edit: "Done in".into(),
            ..Typed::default()
        };
        let unsent = model.unsent(typed());
        assert_eq!(unsent.open, Some(thread_id));
        assert_eq!(unsent.messages.len(), 1);
        assert_eq!((unsent.comments.len(), unsent.edits.len()), (1, 1));

        let mut again = WorkspaceModel::fixture_with_projects();
        again.restore_unsent(&reread(&unsent));
        assert!(!again.commit_box_clears(), "the message is for this thread");
        // The comments wait until their pull request is opened.
        let kept = again.unsent(Typed {
            comment: String::new(),
            edit: String::new(),
            ..typed()
        });
        assert_eq!(kept, unsent);
    }

    #[test]
    fn what_belongs_to_something_gone_is_dropped() {
        let gone = ThreadId::new(99);
        let unsent = Unsent {
            open: Some(gone),
            draft: UnsentDraft {
                project_id: Some(ProjectId::new(99)),
                attachments: vec![file("a.rs")],
                model: Some("opus".into()),
                ..UnsentDraft::default()
            },
            messages: vec![UnsentMessage {
                thread_id: gone,
                text: "Go on".into(),
                attachments: vec![file("b.rs")],
                excerpts: Vec::new(),
            }],
            ..Unsent::default()
        };
        let mut model = WorkspaceModel::fixture_with_projects();
        model.restore_unsent(&unsent);
        assert_eq!(model.selection(), Selection::Draft(Group::NoProject));
        let kept = model.unsent(Typed::default());
        assert_eq!(kept.draft.attachments, [file("a.rs")]);
        assert_eq!((kept.draft.model, kept.messages), (None, Vec::new()));
    }

    /// The version that reads it may know more, or less.
    #[test]
    fn another_versions_file_is_read() {
        let read: Unsent =
            serde_json::from_str(r#"{"draft":{"text":"a","later":1},"later":[]}"#).unwrap();
        assert_eq!(read.draft.text, "a");
    }
}
