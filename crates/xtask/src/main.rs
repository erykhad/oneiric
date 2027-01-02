/// `println!`, but the program goes on when nobody reads any more, as after
/// `cargo xtask check | head`.
macro_rules! say {
    ($($text:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stdout(), $($text)*);
    }};
}

mod check;
mod drive;
mod rules;
mod setup;
mod shell;
mod test;

use anyhow::{Result, bail};
use std::{env, process::ExitCode};

const USAGE: &str = "\
cargo xtask check             format, lint and test everything
cargo xtask check-repository  only the formatting and the rules; needs no build, changes nothing
cargo xtask check-code        only lint and test
cargo xtask check-release     compile the app as users get it, without test support; minutes the first time
cargo xtask test [<filter>]   run the tests whose names contain the filter
cargo xtask run               build and start the app
cargo xtask drive [<script>]  use the real app as a script says, or as each in crates/oneiric/drive/ does;
                              crates/xtask/src/drive.rs lists what a script can say
cargo xtask setup             once in every new clone or worktree: a check before each push, and a warm build
cargo xtask source <crate>..  print where the source of dependencies is, such as gpui or gpui-kit";

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[&str]) -> Result<()> {
    match args {
        ["check"] => check::all(),
        ["check-repository"] => check::repository(),
        ["check-code"] => check::code(),
        ["check-release"] => check::release(),
        ["test"] => test::run(None),
        ["test", filter] => test::run(Some(filter)),
        ["run"] => drive::start_for_user(),
        ["drive"] => drive::run_all(),
        ["drive", script] => drive::run(script.as_ref()),
        ["setup"] => setup::run(),
        ["source", packages @ ..] if !packages.is_empty() => packages
            .iter()
            .try_for_each(|name| setup::print_source(name)),
        _ => bail!("{USAGE}"),
    }
}
