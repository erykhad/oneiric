use crate::shell::{WORKSPACE, cargo, step};
use anyhow::{Result, bail};

/// For all tests together, without building them. Thousands of tests that
/// neither sleep nor wait need about a second.
const BUDGET_SECONDS: f32 = 10.0;

pub fn run(filter: Option<&str>) -> Result<()> {
    let mut command = cargo(&[&["test"], &WORKSPACE[..], &["--no-fail-fast"]].concat());
    command.args(filter).args(["--", "--quiet"]);
    let log = step(
        "test",
        command,
        "Fix the code, or the test if it is the test that is wrong.",
    )?;
    let Totals { passed, seconds } = totals(&log);
    if passed == 0 {
        let filter = filter.unwrap_or_default();
        bail!("FAILED test. No test has `{filter}` in its name, so nothing was tested.");
    }
    if seconds > BUDGET_SECONDS {
        bail!(
            "FAILED test. The tests ran for {seconds:.1}s, {BUDGET_SECONDS}s at most. \
             `cargo nextest run` shows the time of each. Make the slow ones wait for nothing."
        );
    }
    say!("      {passed} passed in {seconds:.1}s");
    Ok(())
}

#[derive(Debug, Default, PartialEq)]
struct Totals {
    passed: u32,
    seconds: f32,
}

fn totals(log: &str) -> Totals {
    let mut totals = Totals::default();
    for line in log.lines().filter(|line| line.starts_with("test result:")) {
        let number_before = |unit| line.split(unit).next()?.split_whitespace().next_back();
        totals.passed += number_before(" passed")
            .and_then(|n| n.parse().ok())
            .unwrap_or(0);
        totals.seconds += line
            .rsplit(' ')
            .next()
            .and_then(|time| time.strip_suffix('s')?.parse().ok())
            .unwrap_or(0.0);
    }
    totals
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn totals_add_up_all_test_programs() {
        let log = "\
running 2 tests
..
test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 5 filtered out; finished in 0.50s

test result: ok. 11 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 1.25s
";
        let expected = Totals {
            passed: 13,
            seconds: 1.75,
        };
        assert_eq!(totals(log), expected);
        assert_eq!(totals("").passed, 0);
    }
}
