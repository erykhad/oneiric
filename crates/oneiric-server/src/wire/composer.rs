//! What a composer sends and offers, between the wire's words and the
//! domain's (ADR 0023).

use oneiric_core::{Attachment, IssueRef, ThreadSetup, UserMessage};
use oneiric_protocol::composer::{
    WireAttachment, WireCommandOrigin, WireSlashCommand, WireThreadSetup, WireUserMessage,
};
use oneiric_provider_claude::{CommandOrigin, SlashCommand};

pub(crate) fn setup_from_wire(setup: WireThreadSetup) -> ThreadSetup {
    ThreadSetup {
        message: setup
            .message
            .map(|WireUserMessage { text, attachments }| message_from_wire(text, attachments)),
        permission_mode: setup.permission_mode.map(super::permission_mode_from_wire),
        effort: setup.effort,
    }
}

pub(crate) fn message_from_wire(text: String, attachments: Vec<WireAttachment>) -> UserMessage {
    UserMessage {
        text,
        attachments: attachments
            .into_iter()
            .map(|attachment| match attachment {
                WireAttachment::File { path } => Attachment::File { path },
                WireAttachment::Image { path } => Attachment::Image { path },
                WireAttachment::Issue { number, title } => {
                    Attachment::Issue(IssueRef { number, title })
                }
                WireAttachment::PullRequest { number, title } => {
                    Attachment::PullRequest(IssueRef { number, title })
                }
            })
            .collect(),
    }
}

pub(crate) fn attachments(attachments: &[Attachment]) -> Vec<WireAttachment> {
    attachments
        .iter()
        .map(|attachment| match attachment {
            Attachment::File { path } => WireAttachment::File { path: path.clone() },
            Attachment::Image { path } => WireAttachment::Image { path: path.clone() },
            Attachment::Issue(issue) => WireAttachment::Issue {
                number: issue.number,
                title: issue.title.clone(),
            },
            Attachment::PullRequest(pull) => WireAttachment::PullRequest {
                number: pull.number,
                title: pull.title.clone(),
            },
        })
        .collect()
}

pub(crate) fn slash_command(command: SlashCommand) -> WireSlashCommand {
    WireSlashCommand {
        name: command.name,
        description: command.description,
        argument_hint: command.argument_hint,
        origin: match command.origin {
            CommandOrigin::Project => WireCommandOrigin::Project,
            CommandOrigin::User => WireCommandOrigin::User,
            CommandOrigin::Synced => WireCommandOrigin::Synced,
            CommandOrigin::BuiltIn => WireCommandOrigin::BuiltIn,
        },
    }
}

/// A model's full name in the words a person is shown: `claude-opus-5-5`
/// is Opus 5.5, `claude-haiku-4-5-20251001` Haiku 4.5. A name of another
/// shape (a third-party provider's) stays as it is.
pub(crate) fn model_label(model: &str) -> String {
    let words = |model: &str| {
        let mut parts = model.strip_prefix("claude-")?.split('-');
        let family = parts
            .next()
            .filter(|f| f.chars().all(char::is_alphabetic))?;
        let mut first = family.chars();
        let family = first
            .next()?
            .to_uppercase()
            .chain(first)
            .collect::<String>();
        let version: Vec<&str> = parts
            .take_while(|part| part.len() <= 2 && part.chars().all(|c| c.is_ascii_digit()))
            .collect();
        (!version.is_empty()).then(|| format!("{family} {}", version.join(".")))
    };
    words(model).unwrap_or_else(|| model.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_models_full_name_is_worded() {
        assert_eq!(model_label("claude-opus-5-5"), "Opus 5.5");
        assert_eq!(model_label("claude-haiku-4-5-20251001"), "Haiku 4.5");
        assert_eq!(model_label("claude-fable-5"), "Fable 5");
        let other = "us.anthropic.claude-opus-5-5-v1:0";
        assert_eq!(model_label(other), other);
    }
}
