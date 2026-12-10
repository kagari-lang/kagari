//! Lower checked source with optional retained publication demands.
use crate::{
    CompileResult,
    engine::source::CheckedModule,
    error::{CompilationPhase, EmbeddingError},
};
use kagari_compiler::source::{
    admission::CheckedCompilation,
    lower::instances::MirLoweringOptions,
    program::{SourceProgramError, lower_program_with_demands},
};
use kagari_exec::{
    exec_types::named::NamedDeclaration,
    updates::{DemandEnvelope, limits::UpdateError},
};
use kagari_mir::program::{ProgramErrorKind, VerifiedMirProgram};

pub(super) fn lower_mir(
    checked: &CheckedModule,
    compilation: &CheckedCompilation<'_>,
    options: &MirLoweringOptions,
    retained: Option<(&DemandEnvelope, &[NamedDeclaration])>,
) -> CompileResult<VerifiedMirProgram> {
    lower_program_with_demands(compilation, options, retained).map_err(|error| match error {
        SourceProgramError::Lowering { module, error } => {
            let source = &checked
                .program()
                .modules()
                .iter()
                .find(|item| item.lowered.source.module_identity() == module.as_ref())
                .expect("lowered program source")
                .lowered
                .source;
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
    })
}
