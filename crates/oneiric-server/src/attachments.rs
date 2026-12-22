//! What a turn's message becomes on its way to Claude (ADR 0025): the
//! words as typed, then what was attached, as `claude` takes each. A file
//! or folder is mentioned (`@path`), which `claude` reads itself, as in
//! its terminal; an image goes as an image; an issue or pull request is
//! read through the user's `gh` and goes as text. The log keeps the
//! message as the user sent it, so nothing here is recorded.

use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use oneiric_core::{Attachment, IssueRef, UserMessage};
use oneiric_git::Git;
use oneiric_github::{Gh, PullText};
use oneiric_provider_claude::SentImage;

use crate::{composer, start_from};

/// The largest image sent as one; the API takes no more. A larger one is
/// mentioned, and `claude` makes it fit when it reads it.
const MAX_SENT_IMAGE: u64 = 3 * 1024 * 1024 + 512 * 1024;

/// A message as `claude` is given it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Composed {
    pub(crate) text: String,
    pub(crate) images: Vec<SentImage>,
}

/// `message` as `claude`, running in `folder` (`None`: the home folder),
/// is given it. With no `gh`, issues and pull requests are only named.
pub(crate) async fn compose(
    message: &UserMessage,
    folder: Option<PathBuf>,
    gh: Option<&dyn Gh>,
) -> Composed {
    let mut mentions = Vec::new();
    let mut read = Vec::new();
    let mut images = Vec::new();
    for attachment in &message.attachments {
        match attachment {
            Attachment::File { path } => mentions.push(mention(path)),
            Attachment::Image { path } => match image(path).await {
                Some(image) => images.push(image),
                None => mentions.push(mention(path)),
            },
            Attachment::Issue(issue) => read.push(match (gh, &folder) {
                (Some(gh), Some(folder)) => start_from::issue_text(folder, issue, gh).await,
                _ => issue.named(),
            }),
            Attachment::PullRequest(pull) => read.push(match (gh, &folder) {
                (Some(gh), Some(folder)) => pull_text(folder, pull, gh).await,
                _ => attachment.name(),
            }),
        }
    }
    let typed = Some(message.text.clone()).filter(|text| !text.trim().is_empty());
    // One already in the words is not said twice.
    mentions.retain(|mention| !mentions_already(&message.text, mention));
    let mentions = Some(mentions.join("\n")).filter(|mentions| !mentions.is_empty());
    Composed {
        text: typed
            .into_iter()
            .chain(mentions)
            .chain(read)
            .collect::<Vec<_>>()
            .join("\n\n"),
        images,
    }
}

/// `path` as `claude` takes a mention: in quotes when it has anything a
/// bare one ends at.
fn mention(path: &str) -> String {
    let plain = |c: char| c.is_alphanumeric() || "/\\:._-+".contains(c);
    if path.chars().all(plain) {
        format!("@{path}")
    } else {
        format!("@\"{path}\"")
    }
}

/// Whether `text` has `mention` as a word of its own (`@src` is not in
/// `@src/a.rs`).
fn mentions_already(text: &str, mention: &str) -> bool {
    if mention.ends_with('"') {
        return text.contains(mention);
    }
    text.split_whitespace()
        .any(|word| word.trim_end_matches([',', '.', ';', ':', ')', '?', '!']) == mention)
}

/// The image at `path`, if it is one a model takes and not too large.
async fn image(path: &str) -> Option<SentImage> {
    let path = path.to_owned();
    let read = tokio::task::spawn_blocking(move || {
        if std::fs::metadata(&path).ok()?.len() > MAX_SENT_IMAGE {
            return None;
        }
        let bytes = std::fs::read(&path).ok()?;
        Some(SentImage {
            media_type: composer::media_type(&bytes)?.to_owned(),
            data: BASE64_STANDARD.encode(&bytes),
        })
    });
    read.await.ok().flatten()
}

/// Pull request `pull` of the repository at `repo`, as `gh` reads it, or
/// only its name if it cannot.
async fn pull_text(repo: &Path, pull: &IssueRef, gh: &dyn Gh) -> String {
    let read = async {
        let git = Git::find().map_err(|err| err.to_string())?;
        let on_github = start_from::github_repo(&git, repo).await?;
        oneiric_github::pull(gh, &on_github, pull.number)
            .await
            .map_err(|err| err.to_string())
    };
    match read.await {
        Ok(pull) => pull_words(&pull),
        Err(err) => {
            tracing::warn!(number = pull.number, %err, "could not read an attached pull request");
            Attachment::PullRequest(pull.clone()).name()
        }
    }
}

/// A pull request for an agent: its number and title, address and
/// branches, how to read what it changes, then its description.
fn pull_words(pull: &PullText) -> String {
    let mut words = format!(
        "Pull request #{number}: {title}\n{url}\nMerges {branch} into {base}. `gh pr diff {number}` shows its changes.",
        number = pull.number,
        title = pull.title.trim(),
        url = pull.url,
        branch = pull.branch,
        base = pull.base,
    );
    let body = pull.body.trim();
    if !body.is_empty() {
        words.push_str("\n\n");
        words.push_str(body);
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(text: &str, attachments: Vec<Attachment>) -> UserMessage {
        UserMessage {
            text: text.into(),
            attachments,
        }
    }

    fn file(path: &str) -> Attachment {
        Attachment::File { path: path.into() }
    }

    #[tokio::test]
    async fn files_are_mentioned_after_the_words_once() {
        let sent = message(
            "Reuse the key from @src/limit.rs",
            vec![file("src/limit.rs"), file("src"), file(r"C:\my notes\a.md")],
        );
        assert_eq!(
            compose(&sent, None, None).await,
            Composed {
                text: "Reuse the key from @src/limit.rs\n\n@src\n@\"C:\\my notes\\a.md\"".into(),
                images: Vec::new(),
            }
        );
        // Words alone go exactly as typed.
        let typed = message(" hi\n", Vec::new());
        assert_eq!(compose(&typed, None, None).await.text, " hi\n");
    }

    #[tokio::test]
    async fn an_image_goes_as_one_and_anything_else_is_mentioned() {
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str| folder.path().join(name).to_string_lossy().into_owned();
        std::fs::write(path("a.png"), b"\x89PNG\r\n\x1a\nrest").unwrap();
        std::fs::write(path("b.png"), "not an image").unwrap();
        let image = |name: &str| Attachment::Image { path: path(name) };
        let sent = compose(
            &message("", vec![image("a.png"), image("b.png"), image("gone.png")]),
            None,
            None,
        )
        .await;
        assert_eq!(sent.images.len(), 1);
        assert_eq!(sent.images[0].media_type, "image/png");
        assert_eq!(
            sent.text,
            format!(
                "{}\n{}",
                mention(&path("b.png")),
                mention(&path("gone.png"))
            )
        );
    }

    #[tokio::test]
    async fn an_issue_or_pull_request_that_cannot_be_read_is_named() {
        let named = |number| IssueRef {
            number,
            title: "Stream it".into(),
        };
        let sent = message(
            "Fix these",
            vec![
                Attachment::Issue(named(4)),
                Attachment::PullRequest(named(5)),
            ],
        );
        assert_eq!(
            compose(&sent, None, None).await.text,
            "Fix these\n\nIssue #4: Stream it\n\nPull request #5: Stream it"
        );
    }

    #[test]
    fn a_pull_request_says_what_it_merges_and_how_to_read_it() {
        let pull = PullText {
            number: 131,
            title: "Stream the export ".into(),
            url: "https://github.com/acme/web/pull/131".into(),
            body: "\nLarge orgs time out.\n".into(),
            branch: "stream".into(),
            base: "main".into(),
        };
        assert_eq!(
            pull_words(&pull),
            "Pull request #131: Stream the export\n\
             https://github.com/acme/web/pull/131\n\
             Merges stream into main. `gh pr diff 131` shows its changes.\n\n\
             Large orgs time out."
        );
    }
}
