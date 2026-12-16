//! Shared configuration for the crate's `proptest` suites.
//!
//! Failure persistence is disabled so that a failing run writes no
//! `proptest-regressions/` files into the working tree, which `just handover`
//! requires to stay clean.

use proptest::test_runner::Config;

/// A `proptest` configuration with `cases` generated inputs and no files
/// written to the tree on failure.
pub(crate) fn config(cases: u32) -> Config {
    Config {
        cases,
        failure_persistence: None,
        ..Config::default()
    }
}
