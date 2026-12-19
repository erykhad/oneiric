//! The title bar's application menu, as Zed's title bar has it on Windows
//! and Linux: a hamburger button until a menu opens, then every menu's
//! name, one menu open at a time. Moving the pointer onto another name
//! opens that menu instead; once none is open, the names fold back into
//! the hamburger.

/// Which of the app's menus is open, by name, if any.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct MenuBar {
    open: Option<String>,
}

impl MenuBar {
    /// The open menu's name.
    pub fn open(&self) -> Option<&str> {
        self.open.as_deref()
    }

    /// Whether the names are shown in the hamburger's place: while a menu
    /// is open.
    pub fn is_expanded(&self) -> bool {
        self.open.is_some()
    }

    /// Open the menu `name`, closing any other.
    pub fn open_menu(&mut self, name: &str) {
        self.open = Some(name.to_owned());
    }

    /// The pointer moved onto `name`'s button: it opens if another menu is
    /// open, as a menu bar does; with none open, nothing happens.
    pub fn hover(&mut self, name: &str) {
        if self.is_expanded() {
            self.open_menu(name);
        }
    }

    /// The menu `name` closed. Ignored if another menu has opened since:
    /// the menu left behind says it closed after the next one opened.
    pub fn close(&mut self, name: &str) {
        if self.open() == Some(name) {
            self.open = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_starts_folded() {
        let bar = MenuBar::default();
        assert!(!bar.is_expanded());
        assert_eq!(bar.open(), None);
    }

    /// Opening a menu shows the names; closing it folds them away.
    #[test]
    fn closing_the_open_menu_folds_the_names_away() {
        let mut bar = MenuBar::default();
        bar.open_menu("File");
        assert!(bar.is_expanded());
        assert_eq!(bar.open(), Some("File"));
        bar.close("File");
        assert!(!bar.is_expanded());
    }

    /// While a menu is open, pointing at another name opens that one.
    #[test]
    fn hovering_another_name_switches_menus_while_one_is_open() {
        let mut bar = MenuBar::default();
        bar.hover("Edit");
        assert_eq!(bar.open(), None);
        bar.open_menu("File");
        bar.hover("Edit");
        assert_eq!(bar.open(), Some("Edit"));
    }

    /// The menu switched away from closes after the next one opened; that
    /// leaves the next one open.
    #[test]
    fn a_menu_switched_away_from_does_not_close_the_next() {
        let mut bar = MenuBar::default();
        bar.open_menu("File");
        bar.hover("Edit");
        bar.close("File");
        assert_eq!(bar.open(), Some("Edit"));
    }
}
