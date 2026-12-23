//! Oneiric's own updates in words (ADR 0030). The daemon decides when to
//! check, what is ready and what became of an update ([`WireUpdate`]); this
//! says it: on a card on the settings' General page ([`card`]), and in the
//! main window, where a version that is ready is offered in the account
//! menu and an update the user started is followed to its end
//! ([`UpdateNews`]).
//!
//! A check that failed is said on the card alone: only what the user
//! started may take their attention in the main window.

use oneiric_protocol::updates::{WireNoUpdates, WireUpdate, WireUpdateState};

use super::settings::card::{CardLine, CardList, CardMark, StatusCard};
use super::transcript::time_label;
use super::{Banner, ConnectionStatus, Tone};

/// What installing a version that is ready is called, as in Zed.
pub const RESTART_TO_UPDATE: &str = "Restart to update";
const CHECK_NOW: &str = "Check now";
const CHECKING: &str = "Checking…";
const NOT_STARTED: &str = "The update did not start";

/// The longest reason the card gives; the daemon's log has all of it.
const REASON_CHARS: usize = 120;

/// The window a restart was asked for in, which says what became of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskedIn {
    Workspace,
    Settings,
}

/// What became of asking the daemon to install the version that is ready.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallOutcome {
    /// The updater has taken over.
    Started,
    /// Nothing was done: this many threads are working, so the user is
    /// asked first ([`RestartPrompt`]).
    WouldInterrupt(u64),
    /// Nothing was done, or it is not known, and why.
    NotStarted(String),
}

/// What the card's button asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateAction {
    Check,
    Install,
}

/// The version that can be installed now.
pub fn ready(update: Option<&WireUpdate>) -> Option<&str> {
    match &update?.state {
        WireUpdateState::Ready { version } => Some(version),
        _ => None,
    }
}

/// What the card's button does now; `None` while it does nothing.
pub fn action(update: Option<&WireUpdate>, connection: &ConnectionStatus) -> Option<UpdateAction> {
    if *connection != ConnectionStatus::Connected {
        return None;
    }
    match update?.state {
        WireUpdateState::Ready { .. } => Some(UpdateAction::Install),
        WireUpdateState::Unchecked
        | WireUpdateState::UpToDate { .. }
        | WireUpdateState::CheckFailed { .. }
        | WireUpdateState::InstallFailed { .. } => Some(UpdateAction::Check),
        WireUpdateState::Unavailable { .. }
        | WireUpdateState::Checking
        | WireUpdateState::Downloading { .. }
        | WireUpdateState::Installing { .. } => None,
    }
}

/// The time, as the view reads it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Now {
    /// In milliseconds since the Unix epoch.
    pub ms: u64,
    /// How far local time is ahead of UTC.
    pub utc_offset_ms: i64,
}

/// The General page's card: Oneiric's version and how it stands with a
/// newer one, or why that is not known.
pub fn card(update: Option<&WireUpdate>, connection: &ConnectionStatus, now: Now) -> CardList {
    let update = match (connection, update) {
        (ConnectionStatus::Connected, Some(update)) => update,
        (ConnectionStatus::Disconnected(_), _) => {
            return CardList::Placeholder("Not connected to oneiricd.");
        }
        (ConnectionStatus::Connecting, _) => {
            return CardList::Placeholder("Connecting to oneiricd…");
        }
        (ConnectionStatus::Connected, None) => return CardList::Placeholder("Asking oneiricd…"),
    };
    let (headline, tone, details) = worded(update, now);
    let action = action(Some(update), connection);
    CardList::Cards(vec![StatusCard {
        mark: CardMark::Oneiric,
        id: "oneiric",
        name: "Oneiric",
        headline,
        tone,
        details,
        checking: matches!(
            update.state,
            WireUpdateState::Checking | WireUpdateState::Downloading { .. }
        ),
        check_label: match (&update.state, action) {
            (_, Some(UpdateAction::Install)) | (WireUpdateState::Installing { .. }, _) => {
                RESTART_TO_UPDATE
            }
            (WireUpdateState::Checking, _) => CHECKING,
            _ => CHECK_NOW,
        },
        can_check: action.is_some(),
    }])
}

fn worded(update: &WireUpdate, now: Now) -> (String, Option<Tone>, Vec<CardLine>) {
    let version = CardLine::muted(format!("Version {}", update.version));
    match &update.state {
        WireUpdateState::Unavailable { reason } => unavailable(reason, &update.version),
        WireUpdateState::Unchecked => ("Not checked yet".to_owned(), None, vec![version]),
        WireUpdateState::Checking => (CHECKING.to_owned(), Some(Tone::Accent), vec![version]),
        WireUpdateState::UpToDate { checked_at_ms } => (
            "Up to date".to_owned(),
            Some(Tone::Success),
            vec![CardLine::muted(format!(
                "Version {} · last checked {}",
                update.version,
                time_label(*checked_at_ms, now.ms, now.utc_offset_ms)
            ))],
        ),
        WireUpdateState::Downloading { version: next } => (
            format!("Downloading {next}…"),
            Some(Tone::Accent),
            vec![version],
        ),
        WireUpdateState::Ready { version: next } => (
            format!("{next} is ready"),
            Some(Tone::Accent),
            vec![CardLine::muted(format!(
                "Version {} runs now. Restarting switches to the new one.",
                update.version
            ))],
        ),
        WireUpdateState::Installing { version: next } => (
            format!("Updating to {next}…"),
            Some(Tone::Accent),
            vec![CardLine::muted(
                "Oneiric restarts by itself once the new version runs.",
            )],
        ),
        WireUpdateState::CheckFailed { reason } => (
            "The last check failed".to_owned(),
            Some(Tone::Warning),
            vec![CardLine::toned(clipped(reason), Tone::Warning), version],
        ),
        WireUpdateState::InstallFailed {
            version: next,
            reason,
        } => (
            format!("{next} was not installed"),
            Some(Tone::Error),
            vec![
                CardLine::toned(clipped(reason), Tone::Error),
                CardLine::muted(format!(
                    "Version {} runs on, with nothing lost. Check now to try again.",
                    update.version
                )),
            ],
        ),
    }
}

fn unavailable(reason: &WireNoUpdates, version: &str) -> (String, Option<Tone>, Vec<CardLine>) {
    let (headline, tone, line) = match reason {
        WireNoUpdates::Development => (
            "Development build",
            None,
            format!("Version {version}. Only an installed Oneiric updates itself."),
        ),
        WireNoUpdates::NoKey => (
            "Can’t update itself",
            None,
            format!(
                "Version {version} was built without an update key. Install a release instead."
            ),
        ),
        WireNoUpdates::Superseded { version: next } => (
            "Already updated",
            Some(Tone::Warning),
            format!("Version {next} is installed. It runs once oneiricd is started again."),
        ),
    };
    (headline.to_owned(), tone, vec![CardLine::muted(line)])
}

/// `reason` as a sentence on one line. Too long to read there, it goes
/// without the file it points to, which is in the daemon's log, and then is
/// cut.
fn clipped(reason: &str) -> String {
    let words = reason.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = words.chars();
    let mut line: String = chars
        .next()
        .into_iter()
        .flat_map(char::to_uppercase)
        .chain(chars)
        .collect();
    if line.chars().count() > REASON_CHARS
        && let Some(end) = line.find("; see ")
    {
        line.truncate(end);
    }
    if line.chars().count() <= REASON_CHARS {
        return line;
    }
    let cut: String = line.chars().take(REASON_CHARS - 1).collect();
    format!("{}…", cut.trim_end())
}

/// The question before an update interrupts what `threads` threads do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestartPrompt {
    pub title: String,
    pub body: String,
    pub confirm: &'static str,
}

pub fn restart_prompt(threads: u64) -> RestartPrompt {
    let (are, their) = if threads == 1 {
        ("1 thread is".to_owned(), "its")
    } else {
        (format!("{threads} threads are"), "their")
    };
    RestartPrompt {
        title: "Restart while agents work?".to_owned(),
        body: format!(
            "{are} working. Updating stops {their} turns, commands and terminals. You can \
             retry a stopped turn afterwards."
        ),
        confirm: "Restart anyway",
    }
}

/// What the main window knows of updates: whether one is ready, and, once
/// the user started one, how that goes, across the daemon's restart.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UpdateNews {
    ready: Option<String>,
    /// The version being installed, until a daemon says how that went.
    installing: Option<String>,
    /// Why the update the user started did not go through, until they do
    /// something else.
    failure: Option<Banner>,
}

impl UpdateNews {
    /// The version the account menu offers.
    pub fn ready(&self) -> Option<&str> {
        self.ready.as_deref()
    }

    /// The version being installed.
    pub fn installing(&self) -> Option<&str> {
        self.installing.as_deref()
    }

    /// What the daemon says now.
    pub fn show(&mut self, update: &WireUpdate) {
        self.ready = ready(Some(update)).map(str::to_owned);
        match &update.state {
            WireUpdateState::Installing { version } => {
                self.installing = Some(version.clone());
                self.failure = None;
            }
            // The daemon that comes back says this before it has looked.
            WireUpdateState::Unchecked | WireUpdateState::Checking
                if self.installing.as_ref() != Some(&update.version) => {}
            WireUpdateState::InstallFailed { version, reason } => {
                // One from before this window opened is on the card alone.
                if self.installing.take().as_ref() == Some(version) {
                    self.failure = Some(Banner {
                        tone: Tone::Error,
                        title: format!("Oneiric {version} was not installed"),
                        detail: format!(
                            "Version {} is back, with nothing lost. {}",
                            update.version,
                            clipped(reason)
                        ),
                    });
                }
            }
            _ => self.installing = None,
        }
    }

    /// The daemon is out of reach: nothing can be installed now.
    pub fn disconnected(&mut self) {
        self.ready = None;
    }

    /// The update the user asked for here did not start, for `reason`. With
    /// one under way the reason is only that the daemon went for it.
    pub fn not_started(&mut self, reason: &str) {
        if self.installing.is_none() {
            self.failure = Some(Banner {
                tone: Tone::Error,
                title: NOT_STARTED.to_owned(),
                detail: clipped(reason),
            });
        }
    }

    /// The new version is installed, but this window could not be started
    /// again in it, for `reason`.
    pub fn not_restarted(&mut self, reason: &str) {
        if let Some(version) = self.installing.take() {
            self.failure = Some(Banner {
                tone: Tone::Warning,
                title: format!("Oneiric {version} is installed"),
                detail: format!(
                    "Close this window and start Oneiric again. {}",
                    clipped(reason)
                ),
            });
        }
    }

    /// The user went on to something else.
    pub fn dismiss(&mut self) {
        self.failure = None;
    }

    /// What the window says about an update, if anything: while the daemon
    /// is away for one, in place of its being lost.
    pub(super) fn banner(&self, connection: &ConnectionStatus) -> Option<Banner> {
        match &self.installing {
            Some(version) if *connection != ConnectionStatus::Connected => Some(Banner {
                tone: Tone::Accent,
                title: format!("Updating Oneiric to {version}"),
                detail: "This window restarts by itself once the new version runs.".to_owned(),
            }),
            _ => self
                .failure
                .clone()
                .filter(|_| *connection == ConnectionStatus::Connected),
        }
    }
}

/// How the settings window says that an update asked for there did not
/// start.
pub fn not_started_notice(reason: &str) -> String {
    format!("{NOT_STARTED}: {}", clipped(reason))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: Now = Now {
        ms: 1_797_994_253_000,
        utc_offset_ms: 3_600_000,
    };

    fn update(state: WireUpdateState) -> WireUpdate {
        WireUpdate {
            version: "0.1.0".into(),
            state,
        }
    }

    fn every_state() -> Vec<WireUpdateState> {
        let version = || "0.2.0".to_owned();
        let long = "GET https://github.com/erykhad/oneiric/releases/latest/download/\
                    manifest-stable.json: io: no such host is known, and a good deal more\nof it"
            .to_owned();
        vec![
            WireUpdateState::Unavailable {
                reason: WireNoUpdates::Development,
            },
            WireUpdateState::Unavailable {
                reason: WireNoUpdates::NoKey,
            },
            WireUpdateState::Unavailable {
                reason: WireNoUpdates::Superseded { version: version() },
            },
            WireUpdateState::Unchecked,
            WireUpdateState::Checking,
            WireUpdateState::UpToDate {
                checked_at_ms: NOW.ms - 60_000,
            },
            WireUpdateState::Downloading { version: version() },
            WireUpdateState::Ready { version: version() },
            WireUpdateState::Installing { version: version() },
            WireUpdateState::CheckFailed {
                reason: long.clone(),
            },
            WireUpdateState::InstallFailed {
                version: version(),
                reason: long,
            },
        ]
    }

    fn card_of(state: WireUpdateState) -> StatusCard {
        match card(Some(&update(state)), &ConnectionStatus::Connected, NOW) {
            CardList::Cards(mut cards) if cards.len() == 1 => cards.remove(0),
            other => panic!("no card: {other:?}"),
        }
    }

    /// As every text on a settings page: one or two short sentences.
    #[test]
    fn every_line_is_short_whatever_the_daemon_gives_as_a_reason() {
        for state in every_state() {
            let card = card_of(state);
            assert!(!card.details.is_empty(), "{card:?}");
            for text in card
                .details
                .iter()
                .map(|line| &line.text)
                .chain([&card.headline])
            {
                assert!(text.chars().count() <= 140, "{text}");
                assert!(!text.contains('\n'), "{text}");
            }
        }
        for threads in [1, 12] {
            assert!(restart_prompt(threads).body.chars().count() <= 140);
        }
    }

    #[test]
    fn the_button_does_what_it_says() {
        for state in every_state() {
            let sent = update(state.clone());
            let does = action(Some(&sent), &ConnectionStatus::Connected);
            let card = card_of(state);
            assert_eq!(card.can_check, does.is_some(), "{card:?}");
            match does {
                Some(UpdateAction::Install) => assert_eq!(card.check_label, RESTART_TO_UPDATE),
                Some(UpdateAction::Check) => assert_eq!(card.check_label, CHECK_NOW),
                None => {}
            }
            assert_eq!(action(Some(&sent), &ConnectionStatus::Connecting), None);
        }
        assert_eq!(action(None, &ConnectionStatus::Connected), None);
    }

    #[test]
    fn up_to_date_says_as_of_when() {
        let card = card_of(WireUpdateState::UpToDate {
            checked_at_ms: NOW.ms - 60_000,
        });
        assert_eq!(card.headline, "Up to date");
        assert_eq!(card.details[0].text, "Version 0.1.0 · last checked 03:49");
    }

    #[test]
    fn a_long_reason_goes_without_the_file_it_points_to_first() {
        let why = "the new daemon (pid 18244) exited before it was ready";
        let long = format!("{why}; see C:\\{}\\d.log", "a\\".repeat(60));
        assert_eq!(
            clipped(&long),
            "The new daemon (pid 18244) exited before it was ready"
        );
        assert_eq!(clipped("no; see d.log"), "No; see d.log");
        let cut = clipped(&"word ".repeat(60));
        assert!(cut.ends_with('…') && cut.chars().count() <= REASON_CHARS);
    }

    #[test]
    fn without_a_daemon_there_is_no_card() {
        let ready = update(WireUpdateState::Ready {
            version: "0.2.0".into(),
        });
        for status in [
            ConnectionStatus::Connecting,
            ConnectionStatus::Disconnected("gone".into()),
        ] {
            assert!(matches!(
                card(Some(&ready), &status, NOW),
                CardList::Placeholder(_)
            ));
        }
    }

    #[test]
    fn a_working_thread_is_counted_in_the_question() {
        assert!(restart_prompt(1).body.starts_with("1 thread is working."));
        assert!(restart_prompt(3).body.starts_with("3 threads are working."));
    }

    fn installing(news: &mut UpdateNews) {
        news.show(&update(WireUpdateState::Installing {
            version: "0.2.0".into(),
        }));
    }

    const LOST: fn() -> ConnectionStatus = || ConnectionStatus::Disconnected("closed".into());

    #[test]
    fn an_update_is_followed_across_the_daemons_restart() {
        let mut news = UpdateNews::default();
        news.show(&update(WireUpdateState::Ready {
            version: "0.2.0".into(),
        }));
        assert_eq!(news.ready(), Some("0.2.0"));
        assert_eq!(news.banner(&ConnectionStatus::Connected), None);
        installing(&mut news);
        assert_eq!(news.ready(), None);
        // The reply went down with the connection: that is no failure.
        news.not_started("connection closed");
        news.disconnected();
        let banner = news.banner(&LOST()).unwrap();
        assert_eq!(banner.title, "Updating Oneiric to 0.2.0");

        // The new version's daemon answers.
        news.show(&WireUpdate {
            version: "0.2.0".into(),
            state: WireUpdateState::Unchecked,
        });
        assert_eq!(news.installing(), None);
        assert_eq!(news.banner(&ConnectionStatus::Connected), None);
    }

    #[test]
    fn an_update_that_was_rolled_back_says_why_until_the_user_goes_on() {
        let mut news = UpdateNews::default();
        installing(&mut news);
        news.disconnected();
        news.show(&update(WireUpdateState::Unchecked));
        assert_eq!(news.installing(), Some("0.2.0"), "it has not looked yet");
        news.show(&update(WireUpdateState::InstallFailed {
            version: "0.2.0".into(),
            reason: "the new daemon exited".into(),
        }));
        let banner = news.banner(&ConnectionStatus::Connected).unwrap();
        assert_eq!(banner.title, "Oneiric 0.2.0 was not installed");
        assert!(banner.detail.ends_with("The new daemon exited"));
        // It stays said when the daemon checks again.
        news.show(&update(WireUpdateState::Checking));
        assert!(news.banner(&ConnectionStatus::Connected).is_some());
        news.dismiss();
        assert_eq!(news.banner(&ConnectionStatus::Connected), None);
    }

    /// Nobody asked for either: they are on the General page.
    #[test]
    fn a_failed_check_and_an_old_failure_are_not_news() {
        let mut news = UpdateNews::default();
        for state in [
            WireUpdateState::CheckFailed {
                reason: "offline".into(),
            },
            WireUpdateState::InstallFailed {
                version: "0.2.0".into(),
                reason: "long ago".into(),
            },
        ] {
            news.show(&update(state));
            assert_eq!(news.banner(&ConnectionStatus::Connected), None);
        }
    }

    #[test]
    fn an_update_that_did_not_start_says_why() {
        let mut news = UpdateNews::default();
        news.not_started("another oneiric-updater is running");
        let banner = news.banner(&ConnectionStatus::Connected).unwrap();
        assert_eq!(banner.title, NOT_STARTED);
        assert!(banner.detail.contains("Another oneiric-updater"));
    }
}
