//! Reading the unified diffs GitHub sends: a file's `patch` and a review
//! comment's `diffHunk`, as hunks of lines with their numbers on each side.

/// A run of changed lines and the lines around them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    /// What git says the lines are in ("fn main() {"); empty when it says
    /// nothing.
    pub context: String,
    pub lines: Vec<DiffLine>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: LineKind,
    /// Its number before the change; `None` for one added.
    pub old: Option<u32>,
    /// Its number after the change; `None` for one deleted.
    pub new: Option<u32>,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    Context,
    Added,
    Deleted,
}

/// The hunks of `patch`. What comes before the first hunk's header, or is
/// not a line of one ("\ No newline at end of file"), is left out.
pub(crate) fn parse_patch(patch: &str) -> Vec<Hunk> {
    let mut hunks: Vec<Hunk> = Vec::new();
    let (mut old, mut new) = (0, 0);
    for line in patch.lines() {
        if let Some((from, to, context)) = header(line) {
            (old, new) = (from, to);
            hunks.push(Hunk {
                context: context.to_owned(),
                lines: Vec::new(),
            });
            continue;
        }
        let Some(hunk) = hunks.last_mut() else {
            continue;
        };
        let (kind, text) = match line.split_at_checked(1) {
            Some(("+", text)) => (LineKind::Added, text),
            Some(("-", text)) => (LineKind::Deleted, text),
            Some((" ", text)) => (LineKind::Context, text),
            // An empty context line whose space was trimmed on the way.
            None => (LineKind::Context, ""),
            Some(_) => continue,
        };
        hunk.lines.push(DiffLine {
            kind,
            old: (kind != LineKind::Added).then_some(old),
            new: (kind != LineKind::Deleted).then_some(new),
            text: text.to_owned(),
        });
        if kind != LineKind::Added {
            old += 1;
        }
        if kind != LineKind::Deleted {
            new += 1;
        }
    }
    hunks
}

/// The last `count` lines of `hunk` (a comment's `diffHunk`, which ends
/// with the line the comment is on).
pub(crate) fn last_lines(hunk: &str, count: usize) -> Vec<DiffLine> {
    let mut lines = parse_patch(hunk)
        .pop()
        .map_or(Vec::new(), |hunk| hunk.lines);
    lines.drain(..lines.len().saturating_sub(count));
    lines
}

/// The first old and new line of a hunk's header, "@@ -9,6 +9,8 @@ fn a()",
/// and what follows it.
fn header(line: &str) -> Option<(u32, u32, &str)> {
    let (ranges, context) = line.strip_prefix("@@ -")?.split_once(" @@")?;
    let (old, new) = ranges.split_once(" +")?;
    let first = |range: &str| range.split(',').next()?.parse().ok();
    Some((first(old)?, first(new)?, context.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATCH: &str = "@@ -9,4 +9,5 @@ router\n one\n-two\n+2\n+2.5\n three\n\\ No newline at end of file\n@@ -40 +41 @@\n-@@ old\n+new";

    #[test]
    fn each_line_has_its_number_on_its_own_side() {
        let hunks = parse_patch(PATCH);
        assert_eq!(hunks[0].context, "router");
        let lines: Vec<(LineKind, Option<u32>, Option<u32>, &str)> = hunks[0]
            .lines
            .iter()
            .map(|line| (line.kind, line.old, line.new, line.text.as_str()))
            .collect();
        assert_eq!(
            lines,
            [
                (LineKind::Context, Some(9), Some(9), "one"),
                (LineKind::Deleted, Some(10), None, "two"),
                (LineKind::Added, None, Some(10), "2"),
                (LineKind::Added, None, Some(11), "2.5"),
                (LineKind::Context, Some(11), Some(12), "three"),
            ]
        );
        // A changed line that looks like a header is not one.
        assert_eq!(hunks[1].lines[0].text, "@@ old");
        assert_eq!(hunks[1].lines[1].new, Some(41));
        assert_eq!(hunks.len(), 2);
    }

    #[test]
    fn a_comments_hunk_ends_with_its_line() {
        let last = last_lines("@@ -1,2 +1,3 @@\n a\n+b\n+c", 2);
        let texts: Vec<&str> = last.iter().map(|line| line.text.as_str()).collect();
        assert_eq!(texts, ["b", "c"]);
        assert_eq!(last[1].new, Some(3));
        assert!(last_lines("", 2).is_empty());
    }
}
