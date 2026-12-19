//! A thread's auto-resume after a usage limit (ADR 0012), as its menus
//! offer it (the design canvas's boards 37 and 38): follow the setting,
//! resume at the reset, or don't resume. The wait notice's "Auto-resume"
//! button and the thread's menu show the same choices.

/// The button in the wait notice and the item in the thread's menu.
pub const AUTO_RESUME_LABEL: &str = "Auto-resume";

/// What the choices' menu says over them.
pub const AUTO_RESUME_HEADING: &str = "After a usage limit";

/// A thread's own choice of auto-resume.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AutoResumeChoice {
    /// What `providers.claude.autoResume` says.
    FollowSetting,
    /// Claude waits for the limit and goes on.
    Resume,
    /// The turn stops at the limit.
    DontResume,
}

impl AutoResumeChoice {
    /// In the order the menus list them.
    pub const ALL: [Self; 3] = [Self::FollowSetting, Self::Resume, Self::DontResume];

    /// The choice a thread's row says it has (`auto_resume`).
    pub fn of(auto_resume: Option<bool>) -> Self {
        match auto_resume {
            None => Self::FollowSetting,
            Some(true) => Self::Resume,
            Some(false) => Self::DontResume,
        }
    }

    /// What `set_auto_resume` sends for it.
    pub fn wire(self) -> Option<bool> {
        match self {
            Self::FollowSetting => None,
            Self::Resume => Some(true),
            Self::DontResume => Some(false),
        }
    }

    /// Its name in selectors.
    pub fn id(self) -> &'static str {
        match self {
            Self::FollowSetting => "follow",
            Self::Resume => "resume",
            Self::DontResume => "dont-resume",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::FollowSetting => "Follow setting",
            Self::Resume => "Resume at reset",
            Self::DontResume => "Don’t resume",
        }
    }
}

/// One choice as a menu shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoResumeOption {
    pub choice: AutoResumeChoice,
    pub title: &'static str,
    /// What choosing it means, under its title.
    pub description: String,
    /// The thread has this choice now.
    pub checked: bool,
}

/// The choices for a thread whose row says `auto_resume`, with the
/// setting as the daemon last sent it (`None`: not known yet).
pub fn options(auto_resume: Option<bool>, setting: Option<bool>) -> Vec<AutoResumeOption> {
    let current = AutoResumeChoice::of(auto_resume);
    AutoResumeChoice::ALL
        .into_iter()
        .map(|choice| AutoResumeOption {
            choice,
            title: choice.title(),
            description: match choice {
                AutoResumeChoice::FollowSetting => match setting {
                    Some(true) => "On in Settings, so Claude goes on at the reset.",
                    Some(false) => "Off in Settings, so the turn stops at the limit.",
                    None => "As Settings → Providers → Claude says.",
                },
                AutoResumeChoice::Resume => "Claude waits for the limit and goes on by itself.",
                AutoResumeChoice::DontResume => {
                    "The turn stops at the limit. Send a message to go on."
                }
            }
            .to_owned(),
            checked: choice == current,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thread_with_no_choice_of_its_own_follows_the_setting() {
        let options = options(None, Some(true));
        let titles: Vec<_> = options.iter().map(|o| o.title).collect();
        assert_eq!(
            titles,
            ["Follow setting", "Resume at reset", "Don’t resume"]
        );
        let checked: Vec<_> = options.iter().map(|o| o.checked).collect();
        assert_eq!(checked, [true, false, false]);
        assert_eq!(
            options[0].description,
            "On in Settings, so Claude goes on at the reset."
        );
    }

    #[test]
    fn following_says_what_the_setting_is() {
        assert_eq!(
            options(None, Some(false))[0].description,
            "Off in Settings, so the turn stops at the limit."
        );
        assert_eq!(
            options(None, None)[0].description,
            "As Settings → Providers → Claude says."
        );
    }

    #[test]
    fn a_choice_of_its_own_is_checked_and_sent_as_the_row_holds_it() {
        let checked = |auto_resume| {
            options(auto_resume, Some(true))
                .into_iter()
                .find(|o| o.checked)
                .map(|o| o.choice)
        };
        assert_eq!(checked(Some(true)), Some(AutoResumeChoice::Resume));
        assert_eq!(checked(Some(false)), Some(AutoResumeChoice::DontResume));
        for choice in AutoResumeChoice::ALL {
            assert_eq!(AutoResumeChoice::of(choice.wire()), choice);
        }
    }
}
