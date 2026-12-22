//! A repository's name on GitHub, worked out from a git remote's URL.

use std::fmt;

/// The host whose repositories this crate asks about. GitHub Enterprise
/// hosts come later, with a setting naming them.
pub const GITHUB_HOST: &str = "github.com";

/// A repository on GitHub: `owner/name`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Repo {
    pub owner: String,
    pub name: String,
}

impl Repo {
    pub fn new(owner: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            owner: owner.into(),
            name: name.into(),
        }
    }

    /// The GitHub repository a remote's URL points at, in any form git
    /// takes it: `https://github.com/owner/name.git`, with credentials or
    /// a port, `ssh://git@github.com/owner/name`, `git@github.com:owner/name.git`
    /// or `git://github.com/owner/name`. `None` for any other host, a
    /// local path, or a URL with no owner and name.
    pub fn from_remote_url(url: &str) -> Option<Self> {
        let url = url.trim();
        let (host, path) = match url.split_once("://") {
            Some((scheme, rest)) => {
                if !matches!(
                    scheme.to_ascii_lowercase().as_str(),
                    "https" | "http" | "ssh" | "git" | "git+ssh" | "ssh+git"
                ) {
                    return None;
                }
                let (authority, path) = rest.split_once('/')?;
                (authority, path)
            }
            // The scp-like form, `[user@]host:path`, which git takes only
            // when no slash comes before the colon.
            None => {
                let (authority, path) = url.split_once(':')?;
                if authority.contains('/') {
                    return None;
                }
                (authority, path)
            }
        };
        // Credentials before the host, a port after it.
        let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
        let host = host.split_once(':').map_or(host, |(host, _)| host);
        if !host.eq_ignore_ascii_case(GITHUB_HOST) {
            return None;
        }
        let path = path.trim_matches('/');
        let path = path.strip_suffix(".git").unwrap_or(path);
        let (owner, name) = path.split_once('/')?;
        let valid = |part: &str| {
            !part.is_empty()
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        };
        (valid(owner) && valid(name)).then(|| Self::new(owner, name))
    }
}

impl fmt::Display for Repo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.owner, self.name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(url: &str) -> Option<String> {
        Repo::from_remote_url(url).map(|repo| repo.to_string())
    }

    #[test]
    fn every_form_git_takes_for_github_gives_the_owner_and_name() {
        for url in [
            "https://github.com/erykhad/oneiric",
            "https://github.com/erykhad/oneiric.git",
            "https://github.com/erykhad/oneiric/",
            "http://github.com/erykhad/oneiric.git",
            "https://someone@github.com/erykhad/oneiric.git",
            "https://x-access-token:secret@github.com/erykhad/oneiric",
            "https://GitHub.com/erykhad/oneiric",
            "ssh://git@github.com/erykhad/oneiric.git",
            "ssh://git@github.com:22/erykhad/oneiric",
            "git@github.com:erykhad/oneiric.git",
            "git@github.com:erykhad/oneiric",
            "github.com:erykhad/oneiric",
            "git://github.com/erykhad/oneiric.git",
            "  https://github.com/erykhad/oneiric\n",
        ] {
            assert_eq!(repo(url).as_deref(), Some("erykhad/oneiric"), "{url}");
        }
        assert_eq!(
            repo("https://github.com/some-org/repo.name_2.git").as_deref(),
            Some("some-org/repo.name_2")
        );
    }

    #[test]
    fn other_hosts_and_paths_are_not_github() {
        for url in [
            "https://gitlab.com/erykhad/oneiric.git",
            "git@bitbucket.org:erykhad/oneiric.git",
            "https://github.com.evil.example/erykhad/oneiric",
            "https://github.com/erykhad",
            "https://github.com/",
            "C:/Users/me/repos/oneiric",
            "/srv/git/oneiric.git",
            "../oneiric",
            "file:///srv/git/oneiric.git",
            "https://github.com/erykhad/one iric",
            "",
        ] {
            assert_eq!(repo(url), None, "{url}");
        }
    }
}
