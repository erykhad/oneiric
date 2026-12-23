//! What is written in the workspace's fields and not sent, kept over the
//! app starting again ([`Unsent`]).

use gpui::{App, Context, Window};

use super::WorkspaceView;
use crate::view_model::unsent::{Typed, Unsent};

impl WorkspaceView {
    /// Everything written and not sent.
    pub fn unsent(&self, cx: &App) -> Unsent {
        let mut messages: std::collections::HashMap<_, _> = self
            .message_drafts
            .iter()
            .map(|(thread_id, kept)| (*thread_id, kept.text().to_string()))
            .collect();
        if let Some(shown) = self.message_of {
            messages.insert(shown, self.message_text(cx));
        }
        self.model.unsent(Typed {
            draft: self.composer_text(cx),
            messages,
            commit: self.commit_box.text(cx),
            comment: self.pull_request_comment.text(cx),
            edit: self.pull_request_editor.text(cx),
        })
    }

    /// Put `unsent` back, once the daemon has sent the rows it belongs to,
    /// and show what was shown. Words typed in the new thread's composer
    /// since the window opened stay, after those put back.
    pub fn restore_unsent(&mut self, unsent: Unsent, window: &mut Window, cx: &mut Context<Self>) {
        self.model.restore_unsent(&unsent);
        let typed = self.composer_text(cx);
        let draft = match (unsent.draft.text, typed) {
            (kept, typed) if typed.is_empty() => kept,
            (kept, typed) if kept.is_empty() => typed,
            (kept, typed) => format!("{kept}\n\n{typed}"),
        };
        self.set_composer_text(&draft, window, cx);
        let shown = self.model.selected_thread();
        self.message_of = shown;
        for message in unsent.messages {
            if shown == Some(message.thread_id) {
                self.set_message_text(&message.text, window, cx);
            } else if !message.text.is_empty() {
                self.message_drafts
                    .insert(message.thread_id, message.text.into());
            }
        }
        if let Some(commit) = unsent.commit {
            self.commit_box.set_text(&commit.message, window, cx);
        }
        cx.notify();
    }
}
