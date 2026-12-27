//! Lower checked programs and source changes with their own diagnostics.
use crate::{
    CompileResult,
    engine::source::{
        CheckedModule,
        exports::compact_error,
        observer::{CompileObserver, CompileStage},
    },
    error::{CompilationPhase, EmbeddingError},
};
use kagari_bytecode::patch::Directory;
use kagari_compiler::{
    bytecode::compact_emit::{EmittedPatch, emit_patch},
    source::{
        admission::{Baseline, CheckedCompilation},
        lower::instances::MirLoweringOptions,
        program::{PreparedProgram, SourceProgramError, lower_changes, prepare_program},
    },
};
use kagari_exec::updates::UpdateError;
use kagari_mir::program::{MirChanges, ProgramError, ProgramErrorKind, VerifiedMirProgram};
use kagari_sema::program::{CheckedProgram, update::SourceChanges};
use std::num::NonZeroUsize;

/// The live linker needs the MIR witnesses alongside the emitted changes.
/// An independent binary consumer gets only the encoded patch.
pub(super) struct Change {
    pub(super) emitted: EmittedPatch,
    pub(super) mir: MirChanges,
    pub(super) next: Baseline,
}

impl CheckedModule {
    pub(super) fn admit_change(
        &self,
        previous: &Baseline,
        changes: &SourceChanges,
        options: &MirLoweringOptions,
    ) -> CompileResult<CheckedCompilation<'_>> {
        if let Some(libraries) = &self.inputs().libraries {
            libraries.check_policy(options.overflow)?;
        }
        CheckedCompilation::for_changes(self.program(), previous, changes, &options.cancel)
            .map_err(Self::admission_error)
    }

    pub(super) fn emit_change(
        &self,
        compilation: &CheckedCompilation<'_>,
        changes: &SourceChanges,
        directory: &Directory,
        options: &MirLoweringOptions,
    ) -> CompileResult<Change> {
        let cancel = &options.cancel;
        let mir = lower_changes(compilation, options, directory, changes)
            .map_err(|error| lowering_error(self.program(), error))?;
        let next = compilation
            .baseline(cancel)
            .map_err(Self::admission_error)?;
        let emitted = emit_patch(&mir, directory, options.optimization.level, cancel)
            .map_err(|error| compact_error("patch emission", error, cancel))?;
        Ok(Change { emitted, mir, next })
    }
}

pub(super) fn prepare_mir(
    checked: &CheckedModule,
    compilation: &CheckedCompilation<'_>,
    options: &MirLoweringOptions,
    jobs: NonZeroUsize,
) -> CompileResult<PreparedProgram> {
    options
        .cancel
        .check()
        .map_err(|_| EmbeddingError::Cancelled)?;
    if let Some(libraries) = &checked.inputs().libraries {
        libraries.check_policy(options.overflow)?;
    }
    prepare_program(compilation, options, jobs)
        .map_err(|error| lowering_error(checked.program(), error))
}

pub(super) fn verify_mir(
    prepared: PreparedProgram,
    observer: Option<&dyn CompileObserver>,
) -> CompileResult<VerifiedMirProgram> {
    let notify = observer.map(|sink| move || sink.observe(CompileStage::MirOptimization));
    let hook = notify.as_ref().map(|f| f as &dyn Fn());
    prepared.verify(hook).map_err(verification_error)
}

pub(super) fn lowering_error(
    checked: &CheckedProgram,
    error: SourceProgramError,
) -> EmbeddingError {
    match error {
        SourceProgramError::Lowering { module, error } => {
            let source = checked
                .modules()
                .iter()
                .find(|item| item.lowered.source.module_identity() == module.as_ref())
                .map(|item| item.lowered.source.as_ref());
            EmbeddingError::ir_lowering(error, source)
        }
        SourceProgramError::Update { stage, error } => match error {
            UpdateError::Cancelled => EmbeddingError::Cancelled,
            error => EmbeddingError::Compilation {
                phase: CompilationPhase::MirLowering,
                message: format!("{stage}: {error}"),
            },
        },
        SourceProgramError::Verification(error) => verification_error(error),
    }
}

fn verification_error(error: ProgramError) -> EmbeddingError {
    match error.kind {
        ProgramErrorKind::Cancelled => EmbeddingError::Cancelled,
        kind => EmbeddingError::Compilation {
            phase: CompilationPhase::MirLowering,
            message: format!("{}: {kind:?}", error.module),
        },
    }
}
