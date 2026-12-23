//! `oneiric-updater`: the out-of-process updater, and the release tool that
//! writes manifests. Run `oneiric-updater help` for usage; the command line
//! is [`oneiric_update::cli`].

use std::process::ExitCode;

fn main() -> ExitCode {
    oneiric_update::cli::main(oneiric_update::cli::Releases::of_this_build())
}
