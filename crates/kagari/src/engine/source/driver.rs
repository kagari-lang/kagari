//! One admission and lowering for every output of a checked source request.

use kagari_bytecode::{artifact::CompactArtifact, verify::VerifiedCompactProgram};
use kagari_compiler::{
    bytecode::compact_emit::emit_with_level,
    source::{admission::CheckedCompilation, lower::instances::MirLoweringOptions},
};
use kagari_exec::{exec_types::named::NamedDeclaration, updates::DemandEnvelope};
use kagari_mir::program::VerifiedMirProgram;

use crate::{CompileResult, error::EmbeddingError};

use super::{
    CheckedModule,
    compilation::lower_mir,
    exports::{artifact, compact_error},
};

/// A source profile supplies defaults. Effective arithmetic policy survives
/// independently in the verified program and every exported artifact.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    #[default]
    Dev,
    Release,
}

/// A verified MIR product tied to the inputs that supplied its declarations.
/// Optional text and executable outputs always refer to this exact lowering.
pub struct Lowered<'a> {
    compilation: CheckedCompilation<'a>,
    mir: VerifiedMirProgram,
    options: &'a MirLoweringOptions,
}

impl CheckedModule {
    /// Lower a closed source graph, retaining the verified MIR for inspection
    /// before consuming it for a program or a portable artifact.
    pub fn lower<'a>(&'a self, options: &'a MirLoweringOptions) -> CompileResult<Lowered<'a>> {
        Lowered::new(self, options, None)
    }
}

impl<'a> Lowered<'a> {
    pub(super) fn new(
        checked: &'a CheckedModule,
        options: &'a MirLoweringOptions,
        retained: Option<(&DemandEnvelope, &[NamedDeclaration])>,
    ) -> CompileResult<Self> {
        options
            .cancel
            .check()
            .map_err(|_| EmbeddingError::Cancelled)?;
        let compilation = checked.compilation_input(&options.cancel)?;
        let mir = lower_mir(checked, &compilation, options, retained)?;
        Ok(Self {
            compilation,
            mir,
            options,
        })
    }

    /// Render the verified bodies without repeating source work.
    pub fn render_mir(&self) -> CompileResult<String> {
        self.mir
            .render(&self.options.cancel)
            .map_err(|_| EmbeddingError::Cancelled)
    }

    /// Emit and verify bytecode without constructing a file.
    pub fn into_program(self) -> CompileResult<VerifiedCompactProgram> {
        emit(self.mir, self.options)
    }

    /// Attach exact source text only when requested by the caller.
    pub fn into_artifact(self, retain_source: bool) -> CompileResult<CompactArtifact> {
        let verified = emit(self.mir, self.options)?;
        artifact(
            &self.compilation,
            verified,
            retain_source,
            &self.options.cancel,
        )
    }
}

fn emit(
    mir: VerifiedMirProgram,
    options: &MirLoweringOptions,
) -> CompileResult<VerifiedCompactProgram> {
    let cancel = &options.cancel;
    let program = emit_with_level(&mir, options.optimization.level, cancel)
        .map_err(|error| compact_error("emission", error, cancel))?;
    drop(mir);
    VerifiedCompactProgram::new(program, cancel)
        .map_err(|error| compact_error("verification", error, cancel))
}
