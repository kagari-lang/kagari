//! Lower checked source with optional retained publication demands.
use crate::{
    CompileResult,
    engine::source::{
        CheckedModule,
        observer::{CompileObserver, CompileStage},
    },
    error::{CompilationPhase, EmbeddingError},
};
use kagari_bytecode::evidence::Demands;
use kagari_compiler::source::{
    admission::CheckedCompilation,
    lower::instances::MirLoweringOptions,
    program::{SourceProgramError, lower_program_observed},
};
use kagari_exec::updates::UpdateError;
use kagari_mir::program::{ProgramErrorKind, VerifiedMirProgram};

pub(super) fn lower_mir(
    checked: &CheckedModule,
    compilation: &CheckedCompilation<'_>,
    options: &MirLoweringOptions,
    retained: Option<&Demands>,
    observer: Option<&dyn CompileObserver>,
) -> CompileResult<VerifiedMirProgram> {
    if let Some(libraries) = &checked.inputs().libraries {
        libraries.check_policy(options.overflow)?;
    }
    let notify = observer.map(|sink| move || sink.observe(CompileStage::MirOptimization));
    let hook = notify.as_ref().map(|f| f as &dyn Fn());
    lower_program_observed(compilation, options, retained, hook)
        .map_err(|error| lowering_error(checked, error))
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
        SourceProgramError::Verification(error) => match error.kind {
            ProgramErrorKind::Cancelled => EmbeddingError::Cancelled,
            kind => EmbeddingError::Compilation {
                phase: CompilationPhase::MirLowering,
                message: format!("{}: {kind:?}", error.module),
            },
        },
    }
}
