//! Checked source inputs, retained scheduling and candidate coverage orchestration.

use crate::source::{
    admission::CheckedCompilation,
    lower::{MirLoweringError, instances::MirLoweringOptions},
    program::{
        candidate::CandidateInputs, executable::Requirements, scheduler::Scheduler,
        update_requests::RequestQueue,
    },
};
use kagari_base::identity::ModuleIdentity;
use kagari_bytecode::{evidence::Demands, patch::Directory};
use kagari_exec::updates::UpdateError;
use kagari_mir::program::{MirChanges, ProgramError, VerifiedMirProgram};
use kagari_sema::program::update::SourceChanges;

#[cfg(test)]
use std::time::Instant;

mod boxing_evidence;
mod candidate;
mod changes;
mod demand_planning;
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
    base: &Directory,
    changes: &SourceChanges,
) -> Result<MirChanges, SourceProgramError> {
    changes::lower(program, options, base, changes)
}

/// Lower a verified MIR candidate for the checked graph and optional retained update demands.
/// `None` lowers without historical demands. Missing current declarations or
/// incomplete demand coverage are errors.
pub fn lower_program_with_demands(
    program: &CheckedCompilation<'_>,
    options: &MirLoweringOptions,
    retained: Option<&Demands>,
) -> Result<VerifiedMirProgram, SourceProgramError> {
    lower_program_observed(program, options, retained, None)
}

/// As [lower_program_with_demands], with an optional progress notification
/// once the scheduled candidate is ready to enter MIR optimization.
pub fn lower_program_observed(
    program: &CheckedCompilation<'_>,
    options: &MirLoweringOptions,
    retained: Option<&Demands>,
    before_optimization: Option<&dyn Fn()>,
) -> Result<VerifiedMirProgram, SourceProgramError> {
    let root = program.root().clone();
    let source_inputs = update_records::collect(program, &options.cancel).map_err(|error| {
        SourceProgramError::Lowering {
            module: Box::new(root.clone()),
            error,
        }
    })?;
    let published = retained;
    let retained = retained
        .map(|metadata| {
            update_requests::import_retained(metadata, &source_inputs.declarations, &options.cancel)
        })
        .transpose()
        .map_err(|error| SourceProgramError::Lowering {
            module: Box::new(root.clone()),
            error: error.into(),
        })?
        .unwrap_or_default();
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
    if let Some(published) = published {
        requests
            .publication(published, &options.cancel)
            .map_err(|error| scheduler::lowering_error(&root, error))?;
    }
    for ty in layout_requests {
        options
            .cancel
            .check()
            .map_err(|_| scheduler::lowering_error(&root, MirLoweringError::Cancelled))?;
        requests
            .layout(ty)
            .map_err(|error| scheduler::lowering_error(&root, error))?;
    }
    let inputs = CandidateInputs {
        root: &root,
        options,
        sources: &source_inputs,
        compilation: program,
        retained: &retained,
        exports: &exports,
        published,
    };
    let requirements = Requirements::new(&inputs)
        .map_err(|error| scheduler::lowering_error(&root, error.into()))?;
    let mut scheduler = Scheduler::new(program, &root, options, requests, requirements)?;
    #[cfg(test)]
    let collection_start = Instant::now();
    scheduler.close_demands(published, &retained, &options.cancel)?;
    #[cfg(test)]
    crate::source::work_metrics::collection_work(collection_start.elapsed());
    #[cfg(test)]
    let candidate_start = Instant::now();
    let candidate = candidate::build(scheduler.finish()?, &inputs, before_optimization)?;
    #[cfg(test)]
    crate::source::work_metrics::candidate_work(candidate_start.elapsed());
    candidate::check_retained(&candidate, &options.cancel, &inputs)?;
    Ok(candidate)
}
