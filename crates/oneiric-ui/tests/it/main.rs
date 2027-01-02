//! Views in a window without a screen. One program for all of them, because
//! each file directly in `tests/` is one more program to link.
//! Only a list, so that Git can join what two branches add (.gitattributes).
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "a test fails by panicking, in its helpers too"
)]

mod shell;
mod support;
