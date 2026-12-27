//! Lower a complete checked program or a source edit against an installed directory.

use crate::source::{
    admission::CheckedCompilation,
    lower::{BoxingProofs, MirLoweringError, instances::MirLoweringOptions, test_entries},
    program::{scheduler::Scheduler, update_requests::RequestQueue},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, definition::DefinitionId},
    observe,
};
use kagari_bytecode::patch::Contracts;
use kagari_exec::{
    exec_types::ConcreteFunctionIdentity, source::manifest::SourceManifest, updates::UpdateError,
};
use kagari_mir::{
    passes::PassOptions,
    program::{
        MirChanges, ProgramError, VerifiedMirProgram, records::MirProgram, updates::EvidenceInputs,
    },
};
use kagari_sema::program::{testing::TestInventory, update::SourceChanges};

use std::num::NonZeroUsize;
#[cfg(test)]
use std::time::Instant;

mod boxing_evidence;
mod candidate;
mod changes;
mod dependencies;
mod discovery;
mod executable;
mod exports;
mod interface_requests;
mod scheduler;
mod update_records;
mod update_requests;
mod update_source;
mod views;

#[derive(Debug)]
pub enum SourceProgramError {
    Lowering {
        module: Box<ModuleIdentity>,
        error: MirLoweringError,
    },
    Verification(ProgramError),
    Update {
        stage: &'static str,
        error: UpdateError,
    },
}

impl From<ProgramError> for SourceProgramError {
    fn from(error: ProgramError) -> Self {
        Self::Verification(error)
    }
}

/// Lower a source edit against the exact installed application directory.
/// Existing ordinary callees remain symbolic. Only new or changed concrete
/// bodies are checked, optimized and returned for Compact patch emission.
pub fn lower_changes(
    program: &CheckedCompilation<'_>,
    options: &MirLoweringOptions,
    base: &Contracts,
    changes: &SourceChanges,
) -> Result<MirChanges, SourceProgramError> {
    require_normal(program)?;
    changes::lower(program, options, base, changes)
}

/// Lower and verify a complete checked source program.
pub fn lower_program(
    program: &CheckedCompilation<'_>,
    options: &MirLoweringOptions,
) -> Result<VerifiedMirProgram, SourceProgramError> {
    let prepared = prepare_program(program, options, NonZeroUsize::MIN)?;
    #[cfg(test)]
    let started = Instant::now();
    let result = prepared.verify(None)?;
    #[cfg(test)]
    crate::source::work_metrics::candidate_work(started.elapsed());
    Ok(result)
}

/// Owned lowering results. The caller may release checked inputs before
/// building update evidence and verifying the executable.
pub struct PreparedProgram {
    input: MirProgram<EvidenceInputs>,
    manifest: SourceManifest,
    source_bodies: Vec<(DefinitionId, ConcreteFunctionIdentity)>,
    boxing_proofs: Vec<BoxingProofs>,
    optimization: PassOptions,
    cancel: CancellationToken,
    jobs: NonZeroUsize,
}

/// Prepare an in-memory test graph and its adapter paths in inventory order.
/// An inventory from another snapshot is rejected before lowering, even when
/// the package and all declaration names coincide. Verify the result through
/// the same MIR and Compact gates as any other program before linking.
pub fn prepare_test_program(
    program: &CheckedCompilation<'_>,
    inventory: &TestInventory,
    options: &MirLoweringOptions,
    jobs: NonZeroUsize,
) -> Result<(PreparedProgram, Vec<String>), SourceProgramError> {
    if !program.admits(inventory.program()) {
        return Err(scheduler::lowering_error(
            program.root(),
            MirLoweringError::MissingBinding("test inventory for this compilation"),
        ));
    }
    let mut prepared = prepare_graph(program, options, jobs)?;
    let names = test_entries::attach(
        &mut prepared.input,
        &mut prepared.manifest,
        program,
        inventory,
        &options.cancel,
    )
    .map_err(|error| scheduler::lowering_error(program.root(), error))?;
    Ok((prepared, names))
}

/// Finish all source-dependent work before verifying and linking owned MIR.
pub fn prepare_program(
    program: &CheckedCompilation<'_>,
    options: &MirLoweringOptions,
    jobs: NonZeroUsize,
) -> Result<PreparedProgram, SourceProgramError> {
    require_normal(program)?;
    prepare_graph(program, options, jobs)
}

fn require_normal(program: &CheckedCompilation<'_>) -> Result<(), SourceProgramError> {
    if program.is_test() {
        return Err(scheduler::lowering_error(
            program.root(),
            MirLoweringError::MissingBinding("test inventory required for a test graph"),
        ));
    }
    Ok(())
}

fn prepare_graph(
    program: &CheckedCompilation<'_>,
    options: &MirLoweringOptions,
    jobs: NonZeroUsize,
) -> Result<PreparedProgram, SourceProgramError> {
    let _stage = observe::span("instances.plan");
    let root = program.root().clone();
    let exports =
        exports::lower(program, &options.cancel).map_err(|error| SourceProgramError::Lowering {
            module: Box::new(root.clone()),
            error: error.into(),
        })?;
    let layout_requests = exports::layout_requests(&exports, &options.cancel).map_err(|error| {
        SourceProgramError::Lowering {
            module: Box::new(root.clone()),
            error: error.into(),
        }
    })?;
    let mut requests = RequestQueue::new(program);
    for ty in layout_requests {
        options
            .cancel
            .check()
            .map_err(|_| scheduler::lowering_error(&root, MirLoweringError::Cancelled))?;
        requests
            .layout(ty)
            .map_err(|error| scheduler::lowering_error(&root, error))?;
    }
    let mut scheduler = Scheduler::new(program, &root, options, requests, Default::default())?;
    #[cfg(test)]
    let collection_start = Instant::now();
    let inputs = scheduler.close_program(exports, jobs)?;
    #[cfg(test)]
    crate::source::work_metrics::collection_work(collection_start.elapsed());
    #[cfg(test)]
    let candidate_start = Instant::now();
    let frozen = scheduler.finish()?;
    drop(_stage);
    let _candidate = observe::span("mir.candidate");
    let candidate = candidate::build(frozen, inputs, jobs)?;
    #[cfg(test)]
    crate::source::work_metrics::candidate_work(candidate_start.elapsed());
    Ok(candidate)
}
