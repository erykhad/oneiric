//! What the user sends a thread's provider: words ([`UserMessage::text`])
//! and what goes with them ([`Attachment`]): files, images, and issues and
//! pull requests of the project's repository (ADR 0025). The core only
//! names them; the executor reads what they name when the turn runs.

use crate::{IssueRef, PermissionMode};

/// Something the user attached to a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Attachment {
    /// The file or folder at this path: absolute, or relative to the
    /// thread's working folder.
    File { path: String },
    /// The image at this absolute path, for the provider to look at.
    Image { path: String },
    /// An issue of the project's repository.
    Issue(IssueRef),
    /// A pull request of the project's repository.
    PullRequest(IssueRef),
}

impl Attachment {
    /// What it is called in one line: a file's name, or an issue's or pull
    /// request's number and title.
    pub fn name(&self) -> String {
        match self {
            Self::File { path } | Self::Image { path } => path
                .trim_end_matches(['/', '\\'])
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(path)
                .to_owned(),
            Self::Issue(issue) => issue.named(),
            Self::PullRequest(pull) => {
                format!("Pull request #{}: {}", pull.number, pull.title.trim())
            }
        }
    }
}

/// A message of the user's: what they typed and what they attached. One
/// of the two is there.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UserMessage {
    /// As typed; empty when only attachments were sent.
    pub text: String,
    pub attachments: Vec<Attachment>,
}

impl UserMessage {
    /// Whether there is nothing in it to send.
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty() && self.attachments.is_empty()
    }

    /// The title of a thread that starts with it: its first line with
    /// anything on it, cut at a word near [`TITLE_CHARS`], or the first
    /// attachment's name.
    pub fn title(&self) -> Option<String> {
        self.text
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map(shortened)
            .or_else(|| self.attachments.first().map(|a| shortened(&a.name())))
    }
}

/// Words alone.
impl From<&str> for UserMessage {
    fn from(text: &str) -> Self {
        Self {
            text: text.to_owned(),
            attachments: Vec::new(),
        }
    }
}

/// How long a title made from a message is at most, in characters.
const TITLE_CHARS: usize = 60;

/// `line` cut to [`TITLE_CHARS`] at the last space before it, with an
/// ellipsis, if it is longer.
fn shortened(line: &str) -> String {
    if line.chars().count() <= TITLE_CHARS {
        return line.to_owned();
    }
    let cut: String = line.chars().take(TITLE_CHARS).collect();
    let at_word = cut
        .rsplit_once(char::is_whitespace)
        .map(|(start, _)| start.trim_end())
        .filter(|start| start.chars().count() > TITLE_CHARS / 2)
        .unwrap_or(&cut);
    format!("{at_word}…")
}

/// What a new thread starts with besides where it works: the message its
/// first turn runs, and its own choices for its provider, each `None` to
/// follow the user's settings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThreadSetup {
    /// Sent as soon as the thread can run. With it, a blank title is taken
    /// from it ([`UserMessage::title`]).
    pub message: Option<UserMessage>,
    pub permission_mode: Option<PermissionMode>,
    /// How hard the model thinks, by the name the provider gives the level.
    pub effort: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_is_the_messages_first_line_with_anything_on_it() {
        assert_eq!(
            UserMessage::from("\n  Fix the login bug \nIt fails on Safari.").title(),
            Some("Fix the login bug".to_owned())
        );
        assert_eq!(UserMessage::from(" \n ").title(), None);
    }

    #[test]
    fn a_long_title_is_cut_at_a_word() {
        let title = UserMessage::from(
            "Rate-limit the export routes so that no organisation can send more than ten requests",
        )
        .title()
        .unwrap();
        assert_eq!(
            title,
            "Rate-limit the export routes so that no organisation can…"
        );
        // One long word has nowhere better to cut.
        let title = UserMessage::from("x".repeat(80).as_str()).title().unwrap();
        assert_eq!(title, format!("{}…", "x".repeat(60)));
    }

    #[test]
    fn a_message_of_attachments_alone_is_named_after_the_first() {
        let message = UserMessage {
            text: String::new(),
            attachments: vec![Attachment::File {
                path: r"C:\work\src\main.rs".into(),
            }],
        };
        assert!(!message.is_empty());
        assert_eq!(message.title(), Some("main.rs".to_owned()));
        assert!(UserMessage::default().is_empty());
    }
}
