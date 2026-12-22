//! The issues a pull request's description closes: GitHub's closing
//! keywords ("Closes #12", "fixes: octo/app#12", "Resolves
//! https://github.com/octo/app/issues/12"), found, added and taken out.
//! What is in code or an HTML comment is not text to GitHub, nor here.

use std::ops::Range;

use crate::remote::Repo;

/// The words that make GitHub close an issue when a pull request merges.
const KEYWORDS: [&str; 9] = [
    "close", "closes", "closed", "fix", "fixes", "fixed", "resolve", "resolves", "resolved",
];

/// An issue of a repository, which may be another than the pull request's.
#[derive(Debug, Clone)]
pub(crate) struct Issue {
    pub(crate) repo: Repo,
    pub(crate) number: u64,
}

/// GitHub does not mind the case of a repository's name.
impl PartialEq for Issue {
    fn eq(&self, other: &Self) -> bool {
        self.number == other.number && same_repo(&self.repo, &other.repo)
    }
}

pub(crate) fn same_repo(a: &Repo, b: &Repo) -> bool {
    a.owner.eq_ignore_ascii_case(&b.owner) && a.name.eq_ignore_ascii_case(&b.name)
}

impl Issue {
    pub(crate) fn new(repo: &Repo, number: u64) -> Self {
        Self {
            repo: repo.clone(),
            number,
        }
    }

    /// The issue at the start of `text` ("#12", "GH-12", "octo/app#12", its
    /// page's address), and how long that is; a bare number is `home`'s.
    fn at(text: &str, home: &Repo) -> Option<(Self, usize)> {
        let (repo, start) = if text.starts_with('#') {
            (home.clone(), 1)
        } else if text.get(..3)?.eq_ignore_ascii_case("GH-") {
            (home.clone(), 3)
        } else if let Some(path) = text
            .strip_prefix("https://github.com/")
            .or_else(|| text.strip_prefix("http://github.com/"))
        {
            let (owner, rest) = path.split_once('/')?;
            let (name, rest) = rest.split_once('/')?;
            let number = rest.strip_prefix("issues/")?;
            (named(owner, name)?, text.len() - number.len())
        } else {
            let (full, _) = text.split_once('#')?;
            let (owner, name) = full.split_once('/')?;
            (named(owner, name)?, full.len() + 1)
        };
        let digits = text[start..]
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(text.len() - start);
        let end = start + digits;
        // "#12b" names nothing, nor does a comment on an issue's page.
        let ends = !text[end..].starts_with(|c: char| c.is_alphanumeric() || "_#/".contains(c));
        let number = text[start..end].parse().ok().filter(|_| ends)?;
        Some((Self { repo, number }, end))
    }

    /// "octo/app#12".
    pub(crate) fn full(&self) -> String {
        format!("{}/{}#{}", self.repo.owner, self.repo.name, self.number)
    }

    /// The issue [`Self::full`] names.
    pub(crate) fn from_full(full: &str) -> Option<Self> {
        let (repo, number) = full.split_once('#')?;
        let (owner, name) = repo.split_once('/')?;
        Some(Self {
            repo: named(owner, name)?,
            number: number.parse().ok()?,
        })
    }

    /// As it is named in `home`: "#12", or in full from elsewhere.
    pub(crate) fn short(&self, home: &Repo) -> String {
        if same_repo(&self.repo, home) {
            format!("#{}", self.number)
        } else {
            self.full()
        }
    }
}

fn named(owner: &str, name: &str) -> Option<Repo> {
    let word = |text: &str| {
        !text.is_empty()
            && text
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
    };
    (word(owner) && word(name)).then(|| Repo::new(owner, name))
}

/// A closing keyword and the issue after it.
struct Closing {
    keyword: Range<usize>,
    reference: Range<usize>,
    issue: Issue,
}

/// The issues `body`, a description in `home`, says it closes, in order.
pub(crate) fn closed_by(body: &str, home: &Repo) -> Vec<Issue> {
    find(body, home)
        .into_iter()
        .map(|closing| closing.issue)
        .collect()
}

fn find(body: &str, home: &Repo) -> Vec<Closing> {
    let text = only_text(body);
    let mut found = Vec::new();
    let mut before: Option<char> = None;
    let mut skip_to = 0;
    for (at, c) in text.char_indices() {
        let starts = at >= skip_to && !before.is_some_and(|b| b.is_alphanumeric() || b == '_');
        before = Some(c);
        if !starts || !c.is_ascii_alphabetic() {
            continue;
        }
        let word = text[at..]
            .find(|c: char| !c.is_ascii_alphabetic())
            .map_or(&text[at..], |end| &text[at..at + end]);
        if !KEYWORDS.contains(&word.to_ascii_lowercase().as_str()) {
            continue;
        }
        let after = &text[at + word.len()..];
        let after = after.strip_prefix(':').unwrap_or(after);
        let reference = after.trim_start_matches([' ', '\t']);
        if reference.len() == after.len() {
            continue;
        }
        if let Some((issue, length)) = Issue::at(reference, home) {
            let start = text.len() - reference.len();
            skip_to = start + length;
            found.push(Closing {
                keyword: at..start,
                reference: start..skip_to,
                issue,
            });
        }
    }
    found
}

/// `body` with its code and HTML comments blotted out, byte for byte, so
/// places in it are places in `body`.
fn only_text(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    // What is blotted out until a line of a fence, or a comment's end.
    let mut fence: Option<(char, usize)> = None;
    let mut rest = body;
    let mut line_start = true;
    let blot = |out: &mut String, text: &str| {
        for c in text.chars() {
            if c == '\n' {
                out.push('\n');
            } else {
                out.extend(std::iter::repeat_n('\0', c.len_utf8()));
            }
        }
    };
    while let Some(c) = rest.chars().next() {
        if line_start {
            let line = &rest[..rest.find('\n').map_or(rest.len(), |end| end + 1)];
            let mark = line.trim_start_matches(' ');
            let run = |c: char| mark.len() - mark.trim_start_matches(c).len();
            let opens = ['`', '~'].into_iter().find_map(|c| {
                // A backtick fence's own line has no other backticks.
                let plain = c == '~' || !mark[run(c)..].contains('`');
                (run(c) >= 3 && plain).then(|| (c, run(c)))
            });
            let (inside, next) = match (fence, opens) {
                (Some((c, long)), _) => {
                    let closes = run(c) >= long && mark[run(c)..].trim().is_empty();
                    (true, if closes { None } else { fence })
                }
                (None, opens) => (opens.is_some(), opens),
            };
            fence = next;
            if inside {
                blot(&mut out, line);
                rest = &rest[line.len()..];
                continue;
            }
        }
        let taken = if rest.starts_with("<!--") {
            rest.find("-->").map_or(rest.len(), |end| end + 3)
        } else if c == '`' {
            let long = rest.len() - rest.trim_start_matches('`').len();
            match closing_ticks(&rest[long..], long) {
                Some(end) => long + end,
                None => {
                    // No code: the backticks are only that.
                    out.push_str(&rest[..long]);
                    rest = &rest[long..];
                    line_start = false;
                    continue;
                }
            }
        } else {
            out.push(c);
            rest = &rest[c.len_utf8()..];
            line_start = c == '\n';
            continue;
        };
        blot(&mut out, &rest[..taken]);
        rest = &rest[taken..];
        line_start = false;
    }
    out
}

/// Where the run of exactly `long` backticks that ends inline code ends in
/// `text`, before a blank line, which ends any.
fn closing_ticks(text: &str, long: usize) -> Option<usize> {
    let end = text.find("\n\n").unwrap_or(text.len());
    let mut at = 0;
    while let Some(next) = text[at..end].find('`') {
        let start = at + next;
        let run = text[start..end].len() - text[start..end].trim_start_matches('`').len();
        at = start + run;
        if run == long {
            return Some(at);
        }
    }
    None
}

/// `body` closing each of `issues` too, a line each; those it already
/// closes are left as they are.
pub(crate) fn with_closing(body: &str, home: &Repo, issues: &[Issue]) -> String {
    let closed = closed_by(body, home);
    let lines: Vec<String> = issues
        .iter()
        .filter(|issue| !closed.contains(issue))
        .map(|issue| format!("Closes {}", issue.short(home)))
        .collect();
    let kept = body.trim_end();
    if lines.is_empty() {
        body.to_owned()
    } else if kept.is_empty() {
        lines.join("\n")
    } else {
        format!("{kept}\n\n{}", lines.join("\n"))
    }
}

/// `body` no longer closing `issue`; `None` if it does not. A line that
/// only lists what it closes loses the issue, and goes with its last one;
/// in a sentence only the keyword goes, so the sentence still names it.
pub(crate) fn without_closing(body: &str, home: &Repo, issue: &Issue) -> Option<String> {
    let found = find(body, home);
    if !found.iter().any(|closing| closing.issue == *issue) {
        return None;
    }
    let mut out = String::with_capacity(body.len());
    let mut start = 0;
    for line in body.split_inclusive('\n') {
        let here = start..start + line.len();
        start = here.end;
        let on_line: Vec<&Closing> = found
            .iter()
            .filter(|closing| here.contains(&closing.keyword.start))
            .collect();
        if !on_line.iter().any(|closing| closing.issue == *issue) {
            out.push_str(line);
            continue;
        }
        let mut between = String::new();
        let mut at = here.start;
        for closing in &on_line {
            between.push_str(&body[at..closing.keyword.start]);
            at = closing.reference.end;
        }
        between.push_str(&body[at..here.end]);
        let lists = between
            .chars()
            .all(|c| c.is_whitespace() || ",;.-*+".contains(c));
        let kept: Vec<&str> = on_line
            .iter()
            .filter(|closing| closing.issue != *issue)
            .map(|closing| &body[closing.keyword.start..closing.reference.end])
            .collect();
        if lists && kept.is_empty() {
            continue;
        }
        if lists {
            let first = on_line.first().map_or(here.start, |one| one.keyword.start);
            out.push_str(&body[here.start..first]);
            out.push_str(&kept.join(", "));
            out.push_str(&body[at..here.end]);
            continue;
        }
        let mut at = here.start;
        for closing in on_line {
            if closing.issue == *issue {
                out.push_str(&body[at..closing.keyword.start]);
                at = closing.reference.start;
            }
        }
        out.push_str(&body[at..here.end]);
    }
    Some(out.trim_end().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> Repo {
        Repo::new("Octo", "app")
    }

    fn closed(body: &str) -> Vec<String> {
        closed_by(body, &home())
            .iter()
            .map(|issue| issue.short(&home()))
            .collect()
    }

    #[test]
    fn every_form_github_links_is_found_and_nothing_else() {
        for (body, issues) in [
            ("Closes #12", &["#12"][..]),
            ("fixes: octo/APP#12.", &["#12"]),
            ("RESOLVED https://github.com/octo/app/issues/12", &["#12"]),
            ("Fix GH-12", &["#12"]),
            ("Closes a/b#3, closes #4", &["a/b#3", "#4"]),
            ("żółć fixed #12", &["#12"]),
            ("Two `ticks here, fixes #12", &["#12"]),
            ("See #12", &[]),
            ("Closes #12b", &[]),
            ("Encloses #12", &[]),
            ("Closes#12", &[]),
            ("Closes https://github.com/octo/app/pull/12", &[]),
            ("Closes\n#12", &[]),
        ] {
            assert_eq!(closed(body), issues, "{body}");
        }
    }

    /// GitHub reads no keyword in code, nor in what a template's comment
    /// says to write.
    #[test]
    fn code_and_comments_close_nothing() {
        for body in [
            "`Closes #12`",
            "Write ``a ` Closes #12`` there",
            "```\nCloses #12\n```",
            "~~~ md\n```\nCloses #12\n~~~~",
            "<!-- Closes #12 -->",
            "```\nCloses #12",
            "Closes `x` #12",
        ] {
            assert_eq!(closed(body), [""; 0], "{body}");
        }
        assert_eq!(closed("```\ncode\n```\nCloses #12"), ["#12"]);
        assert_eq!(closed("<!-- żółć -->Closes #12"), ["#12"]);
    }

    fn without(body: &str) -> Option<String> {
        without_closing(body, &home(), &Issue::new(&home(), 12))
    }

    #[test]
    fn a_line_that_lists_what_closes_loses_the_issue() {
        assert_eq!(without("A\n\nCloses #12").as_deref(), Some("A"));
        assert_eq!(without("- Fixes: octo/app#12\r\nB").as_deref(), Some("B"));
        assert_eq!(
            without("- Resolves #12, closes #13\nB").as_deref(),
            Some("- closes #13\nB")
        );
        assert_eq!(
            without("Closes https://github.com/octo/app/issues/12").as_deref(),
            Some("")
        );
    }

    #[test]
    fn a_sentence_keeps_the_issue_it_is_about() {
        assert_eq!(
            without("This fixes #12 by moving the lock.\r\nB").as_deref(),
            Some("This #12 by moving the lock.\r\nB")
        );
        assert_eq!(
            without("`Closes #12` is how.\nCloses #12").as_deref(),
            Some("`Closes #12` is how.")
        );
        assert_eq!(without("See #12"), None);
        assert_eq!(without("Closes a/b#12"), None, "another repository's");
    }

    #[test]
    fn an_issue_is_added_once() {
        let issues = [Issue::new(&home(), 12), Issue::new(&Repo::new("a", "b"), 3)];
        assert_eq!(
            with_closing("Adds it.\n", &home(), &issues),
            "Adds it.\n\nCloses #12\nCloses a/b#3"
        );
        assert_eq!(
            with_closing("fixes #12", &home(), &issues[..1]),
            "fixes #12"
        );
        assert_eq!(with_closing("", &home(), &issues[..1]), "Closes #12");
    }

    #[test]
    fn an_issues_full_name_names_it() {
        let issue = Issue::new(&Repo::new("a", "b"), 3);
        assert_eq!(Issue::from_full(&issue.full()), Some(issue));
        assert_eq!(Issue::from_full("3"), None);
    }
}
