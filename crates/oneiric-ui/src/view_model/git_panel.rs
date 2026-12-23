//! The client preferences (ADR 0006) about the review pane's Changes and
//! History tabs, by the names and with the defaults Zed's git panel has;
//! and what of them a click there changes: the View Options menu's choices
//! ([`ViewChoice`]), and the commit editor hidden or shown for now
//! ([`CommitEditorLayout`]).

use serde::{Deserialize, Serialize};

use super::preferences::{PreferenceControl, PreferenceGroup, PreferenceRow, choices, row};

/// Every preference about the git panel, as this app keeps them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct GitPanelPreferences {
    pub date_format: DateFormat,
    pub group_by: GroupBy,
    /// The list view's order; a tree goes by its folders.
    pub sort_by: SortBy,
    pub view: FileView,
    /// The lines each file adds and removes, and all of them.
    pub diff_stats: bool,
    /// Whether the commit editor shows before the user says.
    pub commit_editor: CommitEditor,
}

impl Default for GitPanelPreferences {
    fn default() -> Self {
        Self {
            date_format: DateFormat::Relative,
            group_by: GroupBy::Status,
            sort_by: SortBy::Path,
            view: FileView::List,
            diff_stats: true,
            commit_editor: CommitEditor::Expanded,
        }
    }
}

choices! {
    /// How a commit says when it was made.
    DateFormat {
        /// "2 hours ago".
        Relative,
        /// "23 Dec 2026, 14:05".
        Absolute,
        /// "2026-12-23 14:05", as Zed's `iso`.
        Iso,
    }
}
choices! {
    /// The sections the files are in.
    GroupBy {
        /// One list, no sections.
        None,
        /// Tracked, then untracked.
        Status,
    }
}
choices! { SortBy { Path, Name } }
choices! {
    FileView {
        /// One row a file, with its folder after its name.
        List,
        /// Folders as rows, each file under its folder.
        Tree,
    }
}
choices! { CommitEditor { Expanded, Collapsed } }

impl PreferenceGroup for GitPanelPreferences {
    const PREFIX: &'static str = "gitPanel.";
    const ROWS: &'static [PreferenceRow] = &[
        row(
            "gitPanel.dateFormat",
            "Date format",
            "How a commit says when it was made. Its tooltip always gives the date and time.",
            PreferenceControl::Menu(&[
                ("relative", "Relative"),
                ("absolute", "Absolute"),
                ("iso", "ISO 8601"),
            ]),
        ),
        row(
            "gitPanel.groupBy",
            "Group by",
            "",
            PreferenceControl::Menu(&[("none", "None"), ("status", "Tracked & Untracked")]),
        ),
        row(
            "gitPanel.sortBy",
            "Sort by",
            "In the list view. A tree goes by its folders.",
            PreferenceControl::Menu(&[("path", "Path"), ("name", "Name")]),
        ),
        row(
            "gitPanel.view",
            "View",
            "The changed files in one list, or under their folders.",
            PreferenceControl::Menu(&[("list", "List"), ("tree", "Tree")]),
        ),
        row(
            "gitPanel.diffStats",
            "Diff stats",
            "The lines added and removed, beside each file and in total.",
            PreferenceControl::Switch,
        ),
        row(
            "gitPanel.commitEditor",
            "Commit editor",
            "Collapsed hides the message until you show it. You can commit either way.",
            PreferenceControl::Menu(&[("expanded", "Expanded"), ("collapsed", "Collapsed")]),
        ),
    ];
}

/// One choice in the View Options menu: a value of a preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewChoice {
    View(FileView),
    SortBy(SortBy),
    GroupBy(GroupBy),
}

impl ViewChoice {
    pub fn label(self) -> &'static str {
        match self {
            ViewChoice::View(FileView::List) => "List",
            ViewChoice::View(FileView::Tree) => "Tree",
            ViewChoice::SortBy(SortBy::Path) => "Path",
            ViewChoice::SortBy(SortBy::Name) => "Name",
            ViewChoice::GroupBy(GroupBy::None) => "None",
            ViewChoice::GroupBy(GroupBy::Status) => "Tracked & Untracked",
        }
    }
}

/// A part of the View Options menu: its header and its choices, each with
/// whether it is the one in use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewMenuSection {
    pub header: &'static str,
    pub choices: Vec<(ViewChoice, bool)>,
}

impl GitPanelPreferences {
    /// The View Options menu, as Zed's: View; Sort By, in the list view;
    /// Group By. (Zed's "Staged & Unstaged" is not here yet.)
    pub fn view_menu(&self) -> Vec<ViewMenuSection> {
        let section = |header, choices: [ViewChoice; 2]| ViewMenuSection {
            header,
            choices: choices
                .into_iter()
                .map(|choice| (choice, self.chosen(choice) == *self))
                .collect(),
        };
        let mut menu = vec![section(
            "View",
            [FileView::List, FileView::Tree].map(ViewChoice::View),
        )];
        if self.view == FileView::List {
            menu.push(section(
                "Sort By",
                [SortBy::Path, SortBy::Name].map(ViewChoice::SortBy),
            ));
        }
        menu.push(section(
            "Group By",
            [GroupBy::None, GroupBy::Status].map(ViewChoice::GroupBy),
        ));
        menu
    }

    /// These once the user picked `choice` in the View Options menu.
    pub fn chosen(self, choice: ViewChoice) -> Self {
        match choice {
            ViewChoice::View(view) => Self { view, ..self },
            ViewChoice::SortBy(sort_by) => Self { sort_by, ..self },
            ViewChoice::GroupBy(group_by) => Self { group_by, ..self },
        }
    }
}

/// How the commit editor is laid out now, as Zed's `CommitEditorLayout`:
/// as [`GitPanelPreferences::commit_editor`] has it until the user shows or
/// hides it, and again once that changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommitEditorLayout {
    layout: Layout,
    /// The preference last followed.
    preferred: CommitEditor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Layout {
    /// Six lines under the files.
    Embedded,
    /// Sharing the tab with the files.
    Filling,
    /// Only its buttons.
    Hidden,
}

impl Default for CommitEditorLayout {
    fn default() -> Self {
        Self {
            layout: Layout::Embedded,
            preferred: CommitEditor::Expanded,
        }
    }
}

impl CommitEditorLayout {
    pub fn is_hidden(self) -> bool {
        self.layout == Layout::Hidden
    }

    pub fn is_filling(self) -> bool {
        self.layout == Layout::Filling
    }

    /// Follow the preference: changing it is asking for it, so it wins over
    /// what the user last did here; one that is as it was changes nothing.
    pub fn follow(&mut self, preferred: CommitEditor) {
        if self.preferred == preferred {
            return;
        }
        self.preferred = preferred;
        if self.is_hidden() != (preferred == CommitEditor::Collapsed) {
            self.toggle_hidden();
        }
    }

    /// Hide the editor, or show it under the files.
    pub fn toggle_hidden(&mut self) {
        self.layout = match self.layout {
            Layout::Hidden => Layout::Embedded,
            Layout::Embedded | Layout::Filling => Layout::Hidden,
        };
    }

    /// Give the editor its share of the tab, or its six lines back.
    pub fn toggle_filling(&mut self) {
        self.layout = match self.layout {
            Layout::Filling => Layout::Embedded,
            Layout::Embedded | Layout::Hidden => Layout::Filling,
        };
    }

    /// Show the editor if it is hidden: something is to be read there.
    pub fn show(&mut self) {
        if self.is_hidden() {
            self.toggle_hidden();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view_model::preferences::assert_rows_change_every_field;

    #[test]
    fn each_preference_has_a_row_that_can_change_it() {
        assert_rows_change_every_field::<GitPanelPreferences>();
    }

    #[test]
    fn the_view_options_menu_is_zeds() {
        let defaults = GitPanelPreferences::default();
        let headers = |preferences: &GitPanelPreferences| {
            let menu = preferences.view_menu();
            menu.iter()
                .map(|section| section.header)
                .collect::<Vec<_>>()
        };
        assert_eq!(headers(&defaults), ["View", "Sort By", "Group By"]);
        assert_eq!(
            defaults.view_menu()[2].choices,
            [
                (ViewChoice::GroupBy(GroupBy::None), false),
                (ViewChoice::GroupBy(GroupBy::Status), true)
            ]
        );
        let tree = defaults.chosen(ViewChoice::View(FileView::Tree));
        assert_eq!(headers(&tree), ["View", "Group By"], "a tree has no sort");
        assert_eq!(
            tree.view_menu()[0].choices,
            [
                (ViewChoice::View(FileView::List), false),
                (ViewChoice::View(FileView::Tree), true)
            ]
        );
    }

    /// The menu and the settings window say the same of the same value.
    #[test]
    fn the_menu_says_what_the_settings_window_does() {
        let mut preferences = GitPanelPreferences::default();
        for (key, header) in [
            ("gitPanel.view", "View"),
            ("gitPanel.sortBy", "Sort By"),
            ("gitPanel.groupBy", "Group By"),
        ] {
            let row = GitPanelPreferences::ROWS.iter().find(|row| row.key == key);
            let PreferenceControl::Menu(offered) = row.unwrap().control else {
                panic!("{key} is chosen in a menu");
            };
            for (value, label) in offered {
                if let Some(changed) = preferences.with(key, (*value).into()) {
                    preferences = changed;
                }
                let menu = preferences.view_menu();
                let section = menu.iter().find(|section| section.header == header);
                let chosen = section.unwrap().choices.iter().find(|(_, chosen)| *chosen);
                assert_eq!(chosen.unwrap().0.label(), *label);
            }
            preferences = GitPanelPreferences::default();
        }
    }

    #[test]
    fn the_commit_editor_starts_as_preferred_and_the_user_can_change_it() {
        let mut layout = CommitEditorLayout::default();
        layout.follow(CommitEditor::Expanded);
        assert!(!layout.is_hidden() && !layout.is_filling());
        layout.toggle_hidden();
        layout.follow(CommitEditor::Expanded);
        assert!(layout.is_hidden(), "the preference did not change");

        let mut layout = CommitEditorLayout::default();
        layout.follow(CommitEditor::Collapsed);
        assert!(layout.is_hidden());
        layout.show();
        layout.follow(CommitEditor::Collapsed);
        assert!(!layout.is_hidden(), "shown until the user hides it");
    }

    #[test]
    fn changing_the_preference_wins_over_what_the_user_did() {
        let mut layout = CommitEditorLayout::default();
        layout.toggle_filling();
        assert!(layout.is_filling());
        layout.follow(CommitEditor::Collapsed);
        assert!(layout.is_hidden() && !layout.is_filling());
        layout.follow(CommitEditor::Expanded);
        assert!(!layout.is_hidden() && !layout.is_filling());
        // Already as asked: a filling editor is not shrunk.
        layout.toggle_hidden();
        layout.toggle_filling();
        layout.follow(CommitEditor::Collapsed);
        layout.toggle_filling();
        layout.follow(CommitEditor::Expanded);
        assert!(layout.is_filling());
    }
}
