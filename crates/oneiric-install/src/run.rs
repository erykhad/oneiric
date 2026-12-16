//! The run token: what tells one run of an update from another run of the
//! same update id.

use std::fmt;

use serde::{Deserialize, Serialize};

/// A random token each run of an update records. Its update fence and its
/// commit file hold it, so neither a trial nor `recover` trusts a fence or a
/// commit an earlier run of a reused id left behind.
///
/// An empty token (from a record written before tokens existed) matches
/// nothing, not even another empty one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RunToken(String);

impl RunToken {
    pub fn new(token: impl Into<String>) -> Self {
        Self(token.into())
    }

    /// A fresh token from the OS random number generator.
    pub fn random() -> Self {
        Self(uuid::Uuid::new_v4().simple().to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// No token: a record written before tokens existed.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether `other` is this same run. Empty tokens match nothing.
    pub fn matches(&self, other: &RunToken) -> bool {
        !self.0.is_empty() && self.0 == other.0
    }
}

impl From<&str> for RunToken {
    fn from(token: &str) -> Self {
        Self::new(token)
    }
}

impl fmt::Display for RunToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_matches_only_itself_and_never_when_empty() {
        let a = RunToken::new("a");
        assert!(a.matches(&RunToken::new("a")));
        assert!(!a.matches(&RunToken::new("b")));
        assert!(!RunToken::default().matches(&RunToken::default()));
    }

    #[test]
    fn random_tokens_differ_and_serialize_as_plain_strings() {
        assert_ne!(RunToken::random(), RunToken::random());
        assert_eq!(serde_json::to_string(&RunToken::new("r")).unwrap(), "\"r\"");
    }
}
