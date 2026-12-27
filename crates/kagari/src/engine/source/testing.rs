//! Check one selected package without creating a deployment or reload baseline.

use super::{SourceSession, analysis::SourceAnalysis, driver::Driver};
use crate::{CompileResult, Engine, error::EmbeddingError};
use kagari_base::cancellation::CancellationToken;
use kagari_package::snapshot::ProgramInputs;
use kagari_sema::program::testing::{TestDeclaration, TestInventory};
use kagari_syntax::parser::Parse;
use std::num::NonZeroUsize;

#[cfg(test)]
mod tests;

/// A complete test inventory. Ordinary compilation and export require a separate Normal capture.
#[derive(Debug)]
pub struct CheckedTests {
    inventory: TestInventory,
}

impl CheckedTests {
    /// Checked declarations in module and function order, before any filtering.
    pub fn cases(&self) -> &[TestDeclaration] {
        self.inventory.cases()
    }
}

/// Check a Test root and its Normal dependencies using the installed providers.
/// Takes optional parser results from the same acquisition. Returns diagnostics
/// for the entire selected variant even when the caller will list a single case.
pub fn check(
    engine: &Engine,
    inputs: &ProgramInputs,
    jobs: NonZeroUsize,
    parses: Vec<Parse>,
    cancel: &CancellationToken,
) -> CompileResult<CheckedTests> {
    if !inputs.is_test() {
        return Err(EmbeddingError::Source {
            message: "test checking requires a test root".into(),
        });
    }
    let mut session = SourceSession::new(Some("/"), engine.0.providers.clone())?;
    session.configure_batch(jobs, parses);
    let driver = Driver::default().with_jobs(jobs);
    let (snapshot, root) = driver.package_snapshot(&session, inputs, cancel)?;
    let analysis = SourceAnalysis::capture(snapshot, root, None, session.source_providers, None)?;
    let checked = driver.check(&analysis, cancel)?;
    let inventory = checked
        .program
        .test_inventory(inputs.root().family.name(), cancel)
        .map_err(|error| analysis.program_error(error))?;
    Ok(CheckedTests { inventory })
}
