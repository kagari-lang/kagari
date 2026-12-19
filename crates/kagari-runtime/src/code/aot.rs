//! Admission of a trusted image and its binding assumptions.

use std::sync::Arc;

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::verify::VerifiedCompactProgram;
use kagari_exec::{jit::JitImage, native_bundle::UpdateMode};
use thiserror::Error;

use crate::compact::jit::tier::Batch;

use super::{
    Bindings, CompiledCode, LinkError, StagedProgram, compiled::CodePreparation,
    host::HostInstallation, poll,
};

/// A trusted AOT image could not be admitted onto its verified product.
#[derive(Debug, Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum AotAdmissionError {
    #[error("AOT body table length mismatch: expected {expected}, got {actual}")]
    BodyTableSize { expected: usize, actual: usize },

    #[error("the verified artifact entry has no AOT body")]
    WrongEntry,

    #[error(transparent)]
    Link(#[from] LinkError),
}

#[derive(Debug)]
pub(crate) struct AotMount {
    pub(super) batch: Arc<Batch>,
    pub(super) updates: UpdateMode,
    pub(super) require_entry: bool,
}

impl StagedProgram {
    /// Check policy before acquiring or decoding a bytecode candidate. A
    /// reloadable mount keeps its general entries on the exact old bodies.
    pub(super) fn update_code(&self) -> Result<CodePreparation<'_>, LinkError> {
        match self.image.code.compiled() {
            CompiledCode::Aot(Some(mount)) if mount.updates == UpdateMode::Static => {
                Err(LinkError::StaticAotUpdate)
            }
            CompiledCode::Aot(Some(mount)) if mount.require_entry => {
                Err(LinkError::RequiredAotUpdate)
            }
            CompiledCode::Aot(_) => Ok(CodePreparation::Aot(None)),
            _ => Ok(CodePreparation::Jit(&self.reload.jit)),
        }
    }

    pub(crate) fn link_aot(
        product: VerifiedCompactProgram,
        image: JitImage,
        updates: UpdateMode,
        require_entry: bool,
        bindings: Bindings,
        cancel: &CancellationToken,
    ) -> Result<Self, AotAdmissionError> {
        poll(cancel)?;
        let expected = product.program().functions.len();
        let actual = image.body_count();
        if actual != expected {
            return Err(AotAdmissionError::BodyTableSize { expected, actual });
        }
        let linked = Self::link_against(
            product,
            None,
            HostInstallation::new(bindings.host),
            bindings.native,
            CodePreparation::Aot(Some(AotMount {
                batch: Batch::mounted(image),
                updates,
                require_entry,
            })),
            cancel,
        )?;
        let image = &linked.image;
        if require_entry
            && image
                .entry()
                .and_then(|slot| image.body_index(slot))
                .and_then(|index| image.code.body(index))
                .filter(|body| !body.is_async)
                .and_then(|body| body.machine.get())
                .is_none()
        {
            return Err(AotAdmissionError::WrongEntry);
        }
        Ok(linked)
    }
}
