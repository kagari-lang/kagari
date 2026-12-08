//! Same-generation MIR and bytecode ownership for source preparation and export.
#[cfg(test)]
use crate::{
    BytecodeArtifact,
    engine::source::{LegacyArtifactOptions, inputs::CompilationInputs},
};
use crate::{
    CompileResult,
    engine::source::CheckedModule,
    error::{CompilationPhase, EmbeddingError},
};
#[cfg(test)]
use kagari_bytecode::{
    artifact::KbcArtifact,
    program::verified::VerifiedBytecodeProgram,
    source_package::{SourcePackageError, VerifiedSourcePackage},
};
use kagari_compiler::source::{
    admission::CheckedCompilation,
    lower::instances::MirLoweringOptions,
    program::{SourceProgramError, lower_program_with_demands},
};
#[cfg(test)]
use kagari_compiler::{
    bytecode::lower_program_to_bytecode, source::source_package::build_source_package,
};
use kagari_exec::{
    exec_types::named::NamedDeclaration,
    updates::{DemandEnvelope, limits::UpdateError},
};
use kagari_mir::program::{ProgramErrorKind, VerifiedMirProgram};
#[cfg(test)]
use std::sync::Arc;

/// Only lowering can pair these products; callers cannot substitute either half.
#[cfg(test)]
pub(crate) struct Compilation {
    bytecode: VerifiedBytecodeProgram,
    mir: VerifiedMirProgram,
    inputs: Arc<CompilationInputs>,
    source: Option<VerifiedSourcePackage>,
}

#[cfg(test)]
impl Compilation {
    pub(crate) fn lower(
        checked: &CheckedModule,
        options: &MirLoweringOptions,
    ) -> CompileResult<Self> {
        Self::lower_impl(checked, options, None)
    }

    /// Reuses the compiler's retained-demand closure and implementation headers.
    pub(crate) fn lower_with_demands(
        checked: &CheckedModule,
        options: &MirLoweringOptions,
        retained: &DemandEnvelope,
        implementation_headers: &[NamedDeclaration],
    ) -> CompileResult<Self> {
        Self::lower_impl(checked, options, Some((retained, implementation_headers)))
    }

    fn lower_impl(
        checked: &CheckedModule,
        options: &MirLoweringOptions,
        retained: Option<(&DemandEnvelope, &[NamedDeclaration])>,
    ) -> CompileResult<Self> {
        let inputs = Arc::new(CompilationInputs::capture(
            checked.inputs().clone(),
            options,
        ));
        let options = inputs.lowering(options.cancel.clone());
        let compilation = checked.compilation_input(&options.cancel)?;
        let mir = lower_mir(checked, &compilation, &options, retained)?;

        let bytecode = lower_program_to_bytecode(&mir, &options.cancel).map_err(|error| {
            if options.cancel.check().is_err() {
                EmbeddingError::Cancelled
            } else {
                EmbeddingError::bytecode_lowering(error)
            }
        })?;

        options
            .cancel
            .check()
            .map_err(|_| EmbeddingError::Cancelled)?;
        let source = bytecode
            .program()
            .update_evidence
            .source_manifest
            .as_ref()
            .map(|_| build_source_package(&compilation, &bytecode, &options.cancel))
            .transpose()
            .map_err(EmbeddingError::from)?;
        Ok(Self {
            source,
            bytecode,
            mir,
            inputs,
        })
    }

    pub(crate) fn inputs(&self) -> &Arc<CompilationInputs> {
        &self.inputs
    }

    pub(crate) fn into_parts(
        self,
    ) -> (
        VerifiedBytecodeProgram,
        VerifiedMirProgram,
        Option<VerifiedSourcePackage>,
    ) {
        (self.bytecode, self.mir, self.source)
    }

    pub(crate) fn export(self, options: LegacyArtifactOptions) -> CompileResult<BytecodeArtifact> {
        let cancel = &options.lowering.cancel;
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        let source = if options.retain_source {
            Some(
                self.source
                    .ok_or(SourcePackageError::MissingManifest)
                    .map_err(EmbeddingError::from)?,
            )
        } else {
            None
        };
        let artifact =
            KbcArtifact::from_verified(self.bytecode, options.build, cancel).and_then(|artifact| {
                match source {
                    Some(source) => KbcArtifact::with_source_package(artifact, &source, cancel),
                    None => Ok(artifact),
                }
            });
        artifact.map_err(|error| {
            if cancel.check().is_err() {
                EmbeddingError::Cancelled
            } else {
                EmbeddingError::artifact_validation(error)
            }
        })
    }
}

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
