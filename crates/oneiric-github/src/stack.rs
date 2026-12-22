//! The stack a pull request sits in: open pull requests based on one
//! another, worked out from the repository's newest open ones, which come
//! with the pull request's overview (ADR 0023). A stack with a pull request
//! outside the newest [`OPEN_PULLS`] ends there.

use serde::Deserialize;

/// How many of the repository's open pull requests, newest first, a stack
/// is looked for among.
pub const OPEN_PULLS: usize = 100;

/// Open pull requests, each merging into the branch of the one before it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stack {
    /// The branch the lowest merges into: the default one, unless the
    /// stack is cut short.
    pub base: String,
    /// From the lowest up through the pull request it was worked out for;
    /// where several build on one, the oldest.
    pub pulls: Vec<StackedPull>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StackedPull {
    pub number: u64,
    pub title: String,
}

impl Stack {
    /// The pull request `number` is based on, which merges first; `None`
    /// for the lowest.
    pub fn under(&self, number: u64) -> Option<&StackedPull> {
        let at = self.pulls.iter().position(|pull| pull.number == number)?;
        self.pulls.get(at.checked_sub(1)?)
    }
}

/// An open pull request, as little of it as a stack needs.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OpenPull {
    pub(crate) number: u64,
    #[serde(default)]
    pub(crate) title: String,
    pub(crate) base_ref_name: String,
    pub(crate) head_ref_name: String,
    #[serde(default)]
    pub(crate) is_cross_repository: bool,
}

/// The stack the open pull request `ours` sits in among the repository's
/// `open` ones (newest first; it may be older than those); `None` when it
/// stands alone.
pub(crate) fn stack_of(
    ours: &OpenPull,
    open: &[OpenPull],
    default_branch: Option<&str>,
) -> Option<Stack> {
    if ours.is_cross_repository {
        return None;
    }
    // A fork's branch is not one of the repository's, whatever its name.
    let open: Vec<&OpenPull> = open
        .iter()
        .filter(|pull| !pull.is_cross_repository)
        .collect();
    let mut stack = vec![ours];
    // Down to the default branch, or as far as open ones go. A pull
    // request already in it would be a cycle.
    while let Some(lowest) = stack.first()
        && Some(lowest.base_ref_name.as_str()) != default_branch
        && let Some(under) = open
            .iter()
            .find(|pull| pull.head_ref_name == lowest.base_ref_name)
        && !stack.iter().any(|pull| pull.number == under.number)
    {
        stack.insert(0, under);
    }
    // Up through the oldest built on each.
    while let Some(highest) = stack.last()
        && let Some(over) = open
            .iter()
            .filter(|pull| pull.base_ref_name == highest.head_ref_name)
            .min_by_key(|pull| pull.number)
        && !stack.iter().any(|pull| pull.number == over.number)
    {
        stack.push(over);
    }
    (stack.len() > 1).then(|| Stack {
        base: stack[0].base_ref_name.clone(),
        pulls: stack
            .into_iter()
            .map(|pull| StackedPull {
                number: pull.number,
                title: pull.title.clone(),
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pull(number: u64, base: &str, head: &str) -> OpenPull {
        OpenPull {
            number,
            title: format!("PR {number}"),
            base_ref_name: base.into(),
            head_ref_name: head.into(),
            is_cross_repository: false,
        }
    }

    fn numbers(stack: Option<Stack>) -> (String, Vec<u64>) {
        let stack = stack.unwrap();
        let numbers = stack.pulls.iter().map(|pull| pull.number).collect();
        (stack.base, numbers)
    }

    #[test]
    fn a_stack_runs_from_the_default_branch_up_through_the_oldest_built_on_each() {
        let open = [
            pull(140, "eng-412", "eng-415"),
            pull(134, "eng-412", "eng-413"),
            pull(135, "eng-413", "eng-414"),
            pull(131, "eng-410", "eng-412"),
            pull(130, "main", "other"),
            pull(129, "main", "eng-410"),
        ];
        assert_eq!(
            numbers(stack_of(&open[3], &open, Some("main"))),
            ("main".into(), vec![129, 131, 134, 135])
        );
        assert_eq!(
            numbers(stack_of(&open[0], &open, Some("main"))),
            ("main".into(), vec![129, 131, 140])
        );
        assert_eq!(stack_of(&open[4], &open, Some("main")), None, "alone");
    }

    #[test]
    fn a_base_with_no_open_pull_request_ends_the_stack() {
        let open = [
            pull(134, "eng-412", "eng-413"),
            pull(131, "eng-410", "eng-412"),
        ];
        assert_eq!(
            numbers(stack_of(&open[0], &open, Some("main"))),
            ("eng-410".into(), vec![131, 134])
        );
    }

    /// Opened before the newest ones GitHub was asked for, it still waits
    /// for the one it is based on.
    #[test]
    fn one_older_than_the_open_ones_read_still_stacks() {
        let open = [pull(131, "main", "eng-412")];
        assert_eq!(
            numbers(stack_of(&pull(7, "eng-412", "old"), &open, Some("main"))),
            ("main".into(), vec![131, 7])
        );
    }

    #[test]
    fn a_cycle_and_a_forks_branch_do_not_stack() {
        let cycle = [pull(1, "b", "a"), pull(2, "a", "b")];
        assert_eq!(numbers(stack_of(&cycle[0], &cycle, Some("main"))).1, [2, 1]);
        let mut fork = pull(2, "main", "a");
        fork.is_cross_repository = true;
        assert_eq!(stack_of(&pull(1, "a", "b"), &[fork], Some("main")), None);
    }
}
