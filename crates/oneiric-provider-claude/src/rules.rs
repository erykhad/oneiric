//! The allow rules Claude keeps in a folder's own settings file,
//! `.claude/settings.local.json` (`permissions.allow`), where "always
//! allow" has Claude save them (ADR 0013): reading them, each worded as
//! what it covers, and taking one out while keeping the rest of the file.
//!
//! These are Claude's settings, not its credentials: nothing here reads
//! `~/.claude.json`, a credentials file or the keychain, and nothing
//! reads or writes outside the folder it is given.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;

use crate::run;

/// One allow rule as the file holds it, with what it covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllowRule {
    /// The rule as Claude wrote it (`Bash(cargo test:*)`).
    pub rule: String,
    /// What it covers, in a few words (`cargo test`).
    pub label: String,
}

/// Why a folder's rules could not be read or changed.
#[derive(Debug, thiserror::Error)]
pub enum RulesError {
    #[error("could not read {}: {source}", path.display())]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{} is not settings Claude can read: {reason}", path.display())]
    Invalid { path: PathBuf, reason: String },
    #[error("could not write {}: {source}", path.display())]
    Write {
        path: PathBuf,
        source: std::io::Error,
    },
}

/// The settings file Claude keeps for `folder`, as its own (not shared
/// with the folder's repository).
fn local_settings(folder: &Path) -> PathBuf {
    folder.join(".claude").join("settings.local.json")
}

/// The allow rules in `folder`'s local settings, in the file's order;
/// none when the file does not exist.
pub fn allow_rules(folder: &Path) -> Result<Vec<AllowRule>, RulesError> {
    let path = local_settings(folder);
    let Some(settings) = read(&path)? else {
        return Ok(Vec::new());
    };
    Ok(settings["permissions"]["allow"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|rule| AllowRule {
            rule: rule.to_owned(),
            label: rule_label(rule),
        })
        .collect())
}

/// Take `rule` out of `folder`'s local settings' allow rules, keeping
/// everything else in the file as it was (its keys in their order).
/// `false` if the file does not hold it.
pub fn remove_allow_rule(folder: &Path, rule: &str) -> Result<bool, RulesError> {
    let path = local_settings(folder);
    let Some(mut settings) = read(&path)? else {
        return Ok(false);
    };
    let Some(allow) = settings
        .get_mut("permissions")
        .and_then(|permissions| permissions.get_mut("allow"))
        .and_then(Value::as_array_mut)
    else {
        return Ok(false);
    };
    let before = allow.len();
    allow.retain(|held| held.as_str() != Some(rule));
    if allow.len() == before {
        return Ok(false);
    }
    let mut text = serde_json::to_string_pretty(&settings).map_err(|err| RulesError::Invalid {
        path: path.clone(),
        reason: err.to_string(),
    })?;
    text.push('\n');
    write(&path, &text)?;
    Ok(true)
}

/// `path`'s settings, or `None` when there is no such file.
fn read(path: &Path) -> Result<Option<Value>, RulesError> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(RulesError::Read {
                path: path.to_owned(),
                source,
            });
        }
    };
    let settings: Value = serde_json::from_str(&text).map_err(|err| RulesError::Invalid {
        path: path.to_owned(),
        reason: err.to_string(),
    })?;
    if !settings.is_object() {
        return Err(RulesError::Invalid {
            path: path.to_owned(),
            reason: "it is not a JSON object".into(),
        });
    }
    Ok(Some(settings))
}

/// Write `text` to `path` through a file beside it, so a crash leaves
/// the old file or the new one, never half of one. Each write has a file
/// of its own, so two at once do not write into the same one.
fn write(path: &Path, text: &str) -> Result<(), RulesError> {
    static WRITES: AtomicU64 = AtomicU64::new(0);
    let failed = |source| RulesError::Write {
        path: path.to_owned(),
        source,
    };
    let beside = path.with_extension(format!(
        "json.oneiric-{}-{}",
        std::process::id(),
        WRITES.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&beside, text).map_err(failed)?;
    std::fs::rename(&beside, path).map_err(|err| {
        let _ = std::fs::remove_file(&beside);
        failed(err)
    })
}

/// What a rule as Claude writes it (`Tool` or `Tool(content)`) covers.
fn rule_label(rule: &str) -> String {
    match rule.split_once('(') {
        Some((tool, rest)) => run::rule_label(tool, rest.strip_suffix(')')),
        None => run::rule_label(rule, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder_with(settings: &str) -> tempfile::TempDir {
        let folder = tempfile::tempdir().unwrap();
        std::fs::create_dir(folder.path().join(".claude")).unwrap();
        std::fs::write(local_settings(folder.path()), settings).unwrap();
        folder
    }

    #[test]
    fn a_folders_allow_rules_are_read_with_what_they_cover() {
        let folder = folder_with(
            r#"{"permissions": {"allow": ["Bash(pnpm add:*)", "Bash(cargo test *)",
                "WebFetch(domain:docs.rs)", "WebSearch", 7], "deny": ["Bash(rm:*)"]}}"#,
        );
        let rules = allow_rules(folder.path()).unwrap();
        let read: Vec<(&str, &str)> = rules
            .iter()
            .map(|rule| (rule.rule.as_str(), rule.label.as_str()))
            .collect();
        assert_eq!(
            read,
            [
                ("Bash(pnpm add:*)", "pnpm add"),
                ("Bash(cargo test *)", "cargo test"),
                ("WebFetch(domain:docs.rs)", "docs.rs"),
                ("WebSearch", "WebSearch"),
            ]
        );
    }

    #[test]
    fn a_folder_with_no_settings_has_no_rules() {
        let folder = tempfile::tempdir().unwrap();
        assert_eq!(allow_rules(folder.path()).unwrap(), []);
        assert!(!remove_allow_rule(folder.path(), "Bash(ls:*)").unwrap());
        let folder = folder_with(r#"{"outputStyle": "Explanatory"}"#);
        assert_eq!(allow_rules(folder.path()).unwrap(), []);
    }

    #[test]
    fn settings_claude_cannot_read_are_a_problem_not_an_empty_list() {
        let folder = folder_with("{ not json");
        assert!(matches!(
            allow_rules(folder.path()),
            Err(RulesError::Invalid { .. })
        ));
        let folder = folder_with("[]");
        assert!(matches!(
            remove_allow_rule(folder.path(), "x"),
            Err(RulesError::Invalid { .. })
        ));
    }

    /// Only the one rule goes; the other settings stay, keys in order.
    #[test]
    fn removing_a_rule_keeps_the_rest_of_the_file() {
        let folder = folder_with(
            r#"{
  "permissions": {
    "allow": ["Bash(pnpm add:*)", "Bash(cargo test *)"],
    "deny": []
  },
  "outputStyle": "Explanatory"
}
"#,
        );
        assert!(remove_allow_rule(folder.path(), "Bash(pnpm add:*)").unwrap());
        assert_eq!(
            std::fs::read_to_string(local_settings(folder.path())).unwrap(),
            r#"{
  "permissions": {
    "allow": [
      "Bash(cargo test *)"
    ],
    "deny": []
  },
  "outputStyle": "Explanatory"
}
"#
        );
        // Gone already: nothing changes.
        assert!(!remove_allow_rule(folder.path(), "Bash(pnpm add:*)").unwrap());
        // Nothing left beside it.
        let left: Vec<_> = std::fs::read_dir(folder.path().join(".claude"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(left, ["settings.local.json"]);
    }
}
