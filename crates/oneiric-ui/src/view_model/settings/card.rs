//! The card the settings window shows for a program the daemon checks:
//! a provider's (Providers), and git's and GitHub's (Source Control); and
//! for Oneiric itself (General). One
//! shape, so every such card looks the same: a mark, a name, where it
//! stands in a tone, and Check again (or, for Oneiric, what can be done now);
//! open, lines under it and the settings that go with it.

use oneiric_protocol::usage::WireProvider;

use crate::view_model::Tone;

/// A list of cards, or why there is none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CardList {
    /// A card each, in the order the daemon sent them.
    Cards(Vec<StatusCard>),
    /// No list to show, and why: one muted line, as Zed draws an empty
    /// panel.
    Placeholder(&'static str),
}

impl CardList {
    /// Whether its cards start open: one alone does, several start folded
    /// so the list reads at a glance.
    pub fn starts_open(&self) -> bool {
        matches!(self, Self::Cards(cards) if cards.len() == 1)
    }
}

/// What a card's header starts with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardMark {
    /// A provider: its agent mark.
    Provider(WireProvider),
    /// The user's `git`.
    Git,
    /// GitHub, through the user's `gh`.
    Github,
    /// Oneiric itself, on the General page.
    Oneiric,
}

/// A program as a card shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusCard {
    pub mark: CardMark,
    /// As selectors name it (`claude`, `git`, `github`).
    pub id: &'static str,
    /// What people call it (`Claude`).
    pub name: &'static str,
    /// Where it stands, in a few words.
    pub headline: String,
    /// The headline's tone; `None`: muted, nothing wrong but nothing to
    /// use either (GitHub not signed in).
    pub tone: Option<Tone>,
    /// What else there is to know, one line each: the version, where the
    /// program is, what to do.
    pub details: Vec<CardLine>,
    /// A check is running.
    pub checking: bool,
    /// What the Check again button says.
    pub check_label: &'static str,
    /// Check again can be asked for now: no check is running.
    pub can_check: bool,
}

/// What Check again says while a check runs, and otherwise.
pub fn check_label(checking: bool) -> &'static str {
    if checking {
        "Checking…"
    } else {
        "Check again"
    }
}

/// One line under a card's headline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardLine {
    pub text: String,
    /// `None`: muted, as plain detail.
    pub tone: Option<Tone>,
}

impl CardLine {
    pub(crate) fn muted(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            tone: None,
        }
    }

    pub(crate) fn toned(text: impl Into<String>, tone: Tone) -> Self {
        Self {
            text: text.into(),
            tone: Some(tone),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_alone_starts_open_and_several_folded() {
        let card = |id| StatusCard {
            mark: CardMark::Git,
            id,
            name: "Git",
            headline: String::new(),
            tone: None,
            details: Vec::new(),
            checking: false,
            check_label: check_label(false),
            can_check: true,
        };
        assert!(CardList::Cards(vec![card("git")]).starts_open());
        assert!(!CardList::Cards(vec![card("git"), card("jj")]).starts_open());
        assert!(!CardList::Placeholder("Connecting…").starts_open());
    }
}
