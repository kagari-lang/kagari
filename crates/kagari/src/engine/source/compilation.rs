//! Lower an initially checked program and report source diagnostics.
use crate::{
    CompileResult,
    engine::source::{
        CheckedModule,
        observer::{CompileObserver, CompileStage},
    },
    error::{CompilationPhase, EmbeddingError},
};
use kagari_compiler::source::{
    admission::CheckedCompilation,
    lower::instances::MirLoweringOptions,
    program::{SourceProgramError, prepare_program},
};
use kagari_exec::updates::UpdateError;
use kagari_mir::program::{PreparedProgram, ProgramError, ProgramErrorKind};
use std::num::NonZeroUsize;

pub(super) fn prepare_mir<'a>(
    checked: &'a CheckedModule,
    options: &MirLoweringOptions,
    jobs: NonZeroUsize,
    observer: Option<&dyn CompileObserver>,
) -> CompileResult<(CheckedCompilation<'a>, PreparedProgram)> {
    options
        .cancel
        .check()
        .map_err(|_| EmbeddingError::Cancelled)?;
    let compilation = checked.compilation_input(&options.cancel)?;
    if let Some(libraries) = &checked.inputs().libraries {
        libraries.check_policy(options.overflow)?;
    }
    let notify = observer.map(|sink| move || sink.observe(CompileStage::MirOptimization));
    let hook = notify.as_ref().map(|f| f as &dyn Fn());
    let prepared = prepare_program(&compilation, options, jobs, hook)
        .map_err(|error| lowering_error(checked, error))?;
    Ok((compilation, prepared))
}

pub(super) fn lowering_error(checked: &CheckedModule, error: SourceProgramError) -> EmbeddingError {
    match error {
        SourceProgramError::Lowering { module, error } => {
            let source = checked
                .program()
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

pub(super) fn verification_error(error: ProgramError) -> EmbeddingError {
    match error.kind {
        ProgramErrorKind::Cancelled => EmbeddingError::Cancelled,
        kind => EmbeddingError::Compilation {
            phase: CompilationPhase::MirLowering,
            message: format!("{}: {kind:?}", error.module),
        },
    }
}
