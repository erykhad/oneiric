//! What the window says about the connection and the last command: the
//! status line ([`status_label`]) and the banner over the centre pane
//! ([`banner`]). Both word a [`CommandOutcome`] with
//! [`CommandOutcome::problem`], the table every surface shares, so they
//! never drift apart.

use crate::view_model::{CommandOutcome, ConnectionStatus, Tone};

/// What the banner over the centre pane says: a headline, what it means,
/// and the state's tone. The full text is
/// [`WorkspaceModel::status_label`](super::WorkspaceModel::status_label).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Banner {
    pub tone: Tone,
    pub title: String,
    pub detail: String,
}

/// What this window's commands are called in the banner and status line.
const SUBJECT: &str = "Command";

/// `headline` as it reads mid-sentence: its first letter in lower case.
fn mid_sentence(headline: &str) -> String {
    let mut chars = headline.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_lowercase().chain(chars).collect()
    })
}

/// Text for the status line: the connection (with the thread count while
/// connected), then what became of the last command, if it is a problem.
pub(super) fn status_label(
    status: &ConnectionStatus,
    notice: Option<&CommandOutcome>,
    thread_count: usize,
) -> String {
    let base = match status {
        ConnectionStatus::Connecting => "Connecting to oneiricd…".to_owned(),
        ConnectionStatus::Connected => format!("{thread_count} threads"),
        ConnectionStatus::Disconnected(reason) => format!("Disconnected: {reason}"),
    };
    match notice.and_then(|outcome| outcome.problem(SUBJECT)) {
        Some(problem) => format!(
            "{base} · {}: {}",
            mid_sentence(&problem.headline),
            problem.reason
        ),
        None => base,
    }
}

/// The banner over the centre pane, if there is anything to say: the
/// daemon is out of reach, or the last command did not go through. While
/// connected with nothing to report there is none.
pub(super) fn banner(status: &ConnectionStatus, notice: Option<&CommandOutcome>) -> Option<Banner> {
    let notice = notice.and_then(|outcome| outcome.problem(SUBJECT));
    let banner = |tone, title: &str, detail: String| Banner {
        tone,
        title: title.to_owned(),
        detail,
    };
    match (status, notice) {
        (ConnectionStatus::Connected, None) => None,
        (ConnectionStatus::Connected, Some(problem)) => Some(banner(
            problem.tone,
            &problem.headline,
            problem.reason.to_owned(),
        )),
        (ConnectionStatus::Connecting, notice) => Some(banner(
            Tone::Warning,
            "Connecting to oneiricd",
            notice.map_or_else(String::new, |problem| {
                format!("{}: {}", problem.headline, problem.reason)
            }),
        )),
        (ConnectionStatus::Disconnected(why), notice) => {
            let mut detail = format!("{why}. Reconnecting.");
            if let Some(problem) = notice {
                detail.push_str(&format!(" {}: {}.", problem.headline, problem.reason));
            }
            Some(banner(Tone::Warning, "Not connected to oneiricd", detail))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The status line and the banner name each problem with the same
    /// words, the status line mid-sentence.
    #[test]
    fn the_status_line_and_the_banner_word_each_problem_alike() {
        let cases = [
            (
                CommandOutcome::Rejected("r".into()),
                "Command rejected",
                "2 threads · command rejected: r",
            ),
            (
                CommandOutcome::Failed("f".into()),
                "Command failed",
                "2 threads · command failed: f",
            ),
            (
                CommandOutcome::NotSent("n".into()),
                "Command not sent",
                "2 threads · command not sent: n",
            ),
            (
                CommandOutcome::Unknown("u".into()),
                "Command may not have been sent",
                "2 threads · command may not have been sent: u",
            ),
        ];
        for (outcome, title, line) in cases {
            assert_eq!(
                status_label(&ConnectionStatus::Connected, Some(&outcome), 2),
                line
            );
            let banner = banner(&ConnectionStatus::Connected, Some(&outcome))
                .unwrap_or_else(|| panic!("no banner for {outcome:?}"));
            assert_eq!(banner.title, title);
            assert!(line.ends_with(&format!(": {}", banner.detail)), "{line}");
        }
    }

    #[test]
    fn an_accepted_command_is_nothing_to_report() {
        assert_eq!(
            status_label(
                &ConnectionStatus::Connected,
                Some(&CommandOutcome::Accepted),
                0
            ),
            "0 threads"
        );
        assert_eq!(
            banner(
                &ConnectionStatus::Connected,
                Some(&CommandOutcome::Accepted)
            ),
            None
        );
    }

    #[test]
    fn a_headline_mid_sentence_starts_in_lower_case() {
        assert_eq!(mid_sentence("Command failed"), "command failed");
        assert_eq!(mid_sentence(""), "");
    }
}
