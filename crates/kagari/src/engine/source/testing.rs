//! Check one selected package without creating a deployment or reload baseline.

use super::{
    ArtifactOptions, CheckedModule, SourceSession,
    analysis::SourceAnalysis,
    compilation::{lowering_error, verify_mir},
    driver::{Driver, emit},
};
use crate::{CompileResult, Engine, Result, TypedFunc, error::EmbeddingError, program::Limits};
use kagari_base::cancellation::CancellationToken;
use kagari_compiler::source::program::prepare_test_program;
use kagari_package::snapshot::ProgramInputs;
use kagari_runtime::compact::Program;
use kagari_sema::{
    db::ProjectView,
    program::testing::{TestDeclaration, TestInventory},
};
use kagari_source::identity::FileId;
use kagari_syntax::parser::Parse;
use std::{num::NonZeroUsize, ops::Range};

#[cfg(test)]
mod tests;

/// A complete test inventory. Ordinary compilation and export require a separate Normal capture.
pub struct CheckedTests {
    inventory: TestInventory,
    engine: Engine,
    jobs: NonZeroUsize,
}

impl CheckedTests {
    /// Checked declarations in module and function order, before any filtering.
    pub fn cases(&self) -> &[TestDeclaration] {
        self.inventory.cases()
    }

    /// Link the complete checked root once and resolve every test entry.
    /// A failure leaves the inventory available to report skipped cases.
    pub fn prepare(&self, cancel: &CancellationToken) -> Result<TestSuite> {
        let engine = &self.engine.0;
        let options = ArtifactOptions::with_policy(engine.overflow, cancel).lowering;
        let checked = self.inventory.program();
        let (prepared, names) = {
            let compilation = engine
                .providers
                .admit(checked, self.jobs, cancel)
                .map_err(CheckedModule::admission_error)?;
            prepare_test_program(&compilation, &self.inventory, &options, self.jobs)
                .map_err(|error| lowering_error(checked, error))?
        };
        let mir = verify_mir(prepared, None)?;
        let verified = emit(mir, &options, Driver::default().with_jobs(self.jobs))?;
        let program = engine.engine.link(verified, cancel)?;
        let mut entries = Vec::with_capacity(names.len());
        for (case, path) in self.cases().iter().zip(names) {
            cancel.check()?;
            let span = case.span();
            entries.push(Entry {
                name: case.name().to_owned(),
                source: case.source_name().to_owned(),
                range: span.start..span.end,
                function: program.bind::<(), ()>(&path)?,
            });
        }
        Ok(TestSuite {
            program,
            limits: engine.limits,
            entries,
        })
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
    let session = SourceSession::new(Some("/"), engine.0.providers.clone())?;
    let analysis = analyze(session, inputs, jobs, parses, cancel)?;
    let checked = analysis.check_with_jobs(jobs, cancel)?;
    let inventory = checked
        .program
        .test_inventory(inputs.root().family.name(), cancel)
        .map_err(|error| analysis.program_error(error))?;
    Ok(CheckedTests {
        inventory,
        engine: engine.clone(),
        jobs,
    })
}

/// Recoverable Test view for source tools. A failed strict check still
/// permits linting eligible bodies, without exposing an exportable module.
pub struct TestAnalysis {
    source: SourceAnalysis,
    jobs: NonZeroUsize,
}

impl TestAnalysis {
    /// Borrow the analysis used for the mandatory checks.
    pub fn snapshot(&self) -> &ProjectView {
        self.source.snapshot()
    }

    /// Selected file in this snapshot.
    pub fn root(&self) -> FileId {
        self.source.root()
    }

    /// Require a valid program and all test signatures, without linking.
    pub fn check(&self, cancel: &CancellationToken) -> CompileResult<()> {
        let checked = self.source.check_with_jobs(self.jobs, cancel)?;
        checked
            .program
            .validate_tests(cancel)
            .map_err(|error| self.source.program_error(error))
    }
}

/// Analyze with a fresh query state and the session's exact declarations,
/// including callback-free host contracts. Requires a captured Test root.
pub fn analyze_for_tools(
    session: &SourceSession,
    inputs: &ProgramInputs,
    jobs: NonZeroUsize,
    parses: Vec<Parse>,
    cancel: &CancellationToken,
) -> CompileResult<TestAnalysis> {
    let source = analyze(session.new_session(), inputs, jobs, parses, cancel)?;
    Ok(TestAnalysis { source, jobs })
}

fn analyze(
    mut session: SourceSession,
    inputs: &ProgramInputs,
    jobs: NonZeroUsize,
    parses: Vec<Parse>,
    cancel: &CancellationToken,
) -> CompileResult<SourceAnalysis> {
    if !inputs.is_test() {
        return Err(EmbeddingError::Source {
            message: "test checking requires a test root".into(),
        });
    }
    session.configure_batch(jobs, parses);
    let driver = Driver::default().with_jobs(jobs);
    let (snapshot, root) = driver.package_snapshot(&session, inputs, cancel)?;
    SourceAnalysis::capture(snapshot, root, None, session.source_providers, None)
}

/// A single immutable installation with private typed bindings. No source
/// session or actor survives preparation.
pub struct TestSuite {
    program: Program,
    limits: Limits,
    entries: Vec<Entry>,
}

struct Entry {
    name: String,
    source: String,
    range: Range<usize>,
    function: TypedFunc<(), ()>,
}

impl TestSuite {
    /// Iterate in canonical module and function order without running script code.
    pub fn cases(&self) -> impl ExactSizeIterator<Item = TestCase<'_>> + '_ {
        self.entries
            .iter()
            .map(|entry| TestCase { suite: self, entry })
    }
}

/// One test bound to the installation that checked its declaration.
pub struct TestCase<'suite> {
    suite: &'suite TestSuite,
    entry: &'suite Entry,
}

impl TestCase<'_> {
    /// Package-qualified name of the authored function.
    pub fn name(&self) -> &str {
        &self.entry.name
    }

    /// Original source file containing the test.
    pub fn source_name(&self) -> &str {
        &self.entry.source
    }

    /// Half-open UTF-8 byte range of the function identifier.
    pub fn byte_range(&self) -> Range<usize> {
        self.entry.range.clone()
    }

    /// Run on a fresh actor and return the original execution failure, if any.
    /// State captured by host services remains the caller's responsibility.
    pub fn run(&self) -> Result<()> {
        self.run_with_cancel(&CancellationToken::default())
    }

    /// Run with the installation's limits and a per-invocation cancellation token.
    pub fn run_with_cancel(&self, cancel: &CancellationToken) -> Result<()> {
        cancel.check()?;
        let limits = self.suite.limits;
        Ok(self
            .suite
            .program
            .runtime(limits.runtime)
            .with_conversion_limits(limits.conversion)
            .call_with_cancel(self.entry.function, (), cancel)?)
    }
}
