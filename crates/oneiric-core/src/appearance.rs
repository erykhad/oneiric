#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scheme {
    Light,
    Dark,
}

impl Appearance {
    pub fn next(self) -> Self {
        match self {
            Self::System => Self::Light,
            Self::Light => Self::Dark,
            Self::Dark => Self::System,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }

    pub fn scheme(self, system: Scheme) -> Scheme {
        match self {
            Self::System => system,
            Self::Light => Scheme::Light,
            Self::Dark => Scheme::Dark,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cycling_visits_every_choice_and_returns() {
        let first = Appearance::default();
        let visited = [first, first.next(), first.next().next()];
        assert_eq!(
            visited,
            [Appearance::System, Appearance::Light, Appearance::Dark]
        );
        assert_eq!(visited[2].next(), first);
    }

    #[test]
    fn only_the_system_choice_follows_the_system() {
        for system in [Scheme::Light, Scheme::Dark] {
            assert_eq!(Appearance::System.scheme(system), system);
            assert_eq!(Appearance::Light.scheme(system), Scheme::Light);
            assert_eq!(Appearance::Dark.scheme(system), Scheme::Dark);
        }
    }
}
