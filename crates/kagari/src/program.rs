//! Executable facade and explicit compiler preparation ownership.
#[cfg(all(feature = "aot-build", not(target_family = "wasm")))]
pub mod aot;
#[cfg(feature = "native")]
pub mod native;
#[cfg(all(test, feature = "source"))]
pub mod update;

#[cfg(test)]
pub use kagari_runtime::program::{Program, ProgramPreparationError};

#[cfg(all(test, feature = "source"))]
use crate::{
    CompileResult,
    engine::source::{
        PreparationOptions, compilation::Compilation as LoweredCompilation,
        inputs::CompilationInputs,
    },
    error::{CompilationPhase, EmbeddingError},
};
#[cfg(test)]
use kagari_base::cancellation::CancellationToken;
#[cfg(test)]
use kagari_bytecode::artifact::{ArtifactCompatibility, KbcArtifact};
#[cfg(all(
    test,
    feature = "source",
    feature = "aot-build",
    target_arch = "x86_64",
    target_os = "windows",
    target_env = "msvc"
))]
use kagari_bytecode::program::verified::VerifiedBytecodeProgram;
#[cfg(all(test, feature = "native"))]
use kagari_mir::program::VerifiedMirProgram;
#[cfg(all(test, feature = "source"))]
use kagari_runtime::{error::RuntimeErrorKind, module::VerifiedProgram};
#[cfg(all(test, any(feature = "source", feature = "native")))]
use std::sync::Arc;

/// Explicit source/MIR preparation for one canonical executable Program.
/// Runtime accepts `program()` and never retains this preparation owner.
/// Keep this value to prepare source edits or native code; installed code cannot recover it.
#[cfg(test)]
#[derive(Debug, Clone)]
pub struct Compilation {
    program: Program,
    #[cfg(feature = "source")]
    compilation: Option<Arc<CompilationInputs>>,
    #[cfg(feature = "native")]
    mir: Option<Arc<VerifiedMirProgram>>,
    #[cfg(all(
        test,
        feature = "source",
        feature = "aot-build",
        target_arch = "x86_64",
        target_os = "windows",
        target_env = "msvc"
    ))]
    aot_bytecode: Option<Arc<VerifiedBytecodeProgram>>,
}

#[cfg(test)]
impl Compilation {
    /// The exact canonical executable, independently shareable and installable.
    pub fn program(&self) -> &Program {
        &self.program
    }

    /// Discard preparation inputs and transfer the executable product.
    pub fn into_program(self) -> Program {
        self.program
    }

    /// Pair checked source/MIR with its executable revision in the preparation owner.
    #[cfg(feature = "source")]
    pub(crate) fn from_compilation(
        compilation: LoweredCompilation,
        options: &PreparationOptions,
        base: Option<&Self>,
    ) -> CompileResult<Self> {
        let inputs = Arc::new(compilation.inputs().with_preparation(options));
        let (bytecode, mir, source) = compilation.into_parts();
        // Runtime adoption consumes the seal needed for bundle export.
        #[cfg(all(
            test,
            feature = "source",
            feature = "aot-build",
            target_arch = "x86_64",
            target_os = "windows",
            target_env = "msvc"
        ))]
        let aot_bytecode = options
            .retain_native_input
            .then(|| Arc::new(bytecode.clone()));
        let mut bytecode = VerifiedProgram::from_bytecode(bytecode);
        if let Some(source) = source {
            bytecode = bytecode
                .with_source_package(source, &options.lowering.cancel)
                .map_err(|error| {
                    if error.kind() == RuntimeErrorKind::Cancelled {
                        EmbeddingError::Cancelled
                    } else {
                        EmbeddingError::Compilation {
                            phase: CompilationPhase::BytecodeLowering,
                            message: format!("source attachment: {error}"),
                        }
                    }
                })?;
        }
        #[cfg(not(feature = "native"))]
        let _ = mir;
        let program = Program::from_verified(bytecode, &options.lowering.cancel)
            .map_err(EmbeddingError::from)?;
        let program = match base {
            Some(base) => base
                .program
                .prepare_replacement(&program, &options.lowering.cancel)
                .map_err(EmbeddingError::from)?,
            None => program,
        };
        Ok(Self {
            program,
            compilation: Some(inputs),
            #[cfg(feature = "native")]
            mir: options.retain_native_input.then(|| Arc::new(mir)),
            #[cfg(all(
                test,
                feature = "source",
                feature = "aot-build",
                target_arch = "x86_64",
                target_os = "windows",
                target_env = "msvc"
            ))]
            aot_bytecode,
        })
    }

    /// Validate a bytecode artifact without source analysis or native preparation.
    /// Diagnostic source attachments do not grant source update or native compilation input.
    pub fn from_artifact(
        artifact: KbcArtifact,
        compatibility: &ArtifactCompatibility,
        cancel: &CancellationToken,
    ) -> Result<Self, ProgramPreparationError> {
        let program = Program::from_artifact(artifact, compatibility, cancel)?;
        Ok(Self {
            program,
            #[cfg(feature = "source")]
            compilation: None,
            #[cfg(feature = "native")]
            mir: None,
            #[cfg(all(
                test,
                feature = "source",
                feature = "aot-build",
                target_arch = "x86_64",
                target_os = "windows",
                target_env = "msvc"
            ))]
            aot_bytecode: None,
        })
    }

    /// Bytecode for bundle emission, sealed by the same lowering as the retained MIR.
    #[cfg(all(
        test,
        feature = "source",
        feature = "aot-build",
        target_arch = "x86_64",
        target_os = "windows",
        target_env = "msvc"
    ))]
    fn aot_bytecode(&self) -> Option<&VerifiedBytecodeProgram> {
        self.aot_bytecode.as_deref()
    }

    /// Source preparation retained verified MIR; backend support remains function-specific.
    #[cfg(feature = "native")]
    pub fn has_native_input(&self) -> bool {
        self.mir.is_some()
    }
}

#[cfg(test)]
mod tests;
