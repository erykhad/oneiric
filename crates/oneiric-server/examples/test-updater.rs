//! `oneiric-updater` for `tests/it/self_update.rs`, never shipped: the same
//! command line, but it trusts the committed test key and reads releases
//! from the plain-HTTP address in [`MANIFEST_URL`], a server of the test's
//! own on this machine. The shipped updater can do neither.
//!
//! An example, because only an example may use the dev-dependencies that
//! make this possible (`oneiric-update`'s `test-support`), and Cargo builds
//! it with the tests.

use std::process::ExitCode;

use oneiric_update::cli::{self, Releases};
use oneiric_update::fetch::Fetcher;
use oneiric_update::trust::TrustedKey;

const MANIFEST_URL: &str = "ONEIRIC_TEST_MANIFEST_URL";
const KEY: &str = include_str!("../../oneiric-update/test-fixtures/test-update-key.pub");

fn main() -> ExitCode {
    let Ok(manifest_url) = std::env::var(MANIFEST_URL) else {
        eprintln!("test-updater: {MANIFEST_URL} is not set");
        return ExitCode::FAILURE;
    };
    cli::main(Releases {
        key: TrustedKey::from_base64(KEY.lines().nth(1).unwrap_or_default()),
        fetcher: Fetcher::allowing_plain_http_for_tests(),
        manifest_url: Some(manifest_url),
    })
}
