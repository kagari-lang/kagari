//! Admission of a trusted image and its binding assumptions.

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::verify::VerifiedCompactProgram;
use kagari_exec::{jit::JitImage, native_bundle::UpdateMode};
use thiserror::Error;

use super::{
    Bindings, LinkError, StagedProgram, compiled::CodePreparation, host::HostInstallation, poll,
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
    pub(super) image: JitImage,
    pub(super) updates: UpdateMode,
    pub(super) require_entry: bool,
}

impl StagedProgram {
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
                image,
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
                .filter(|index| image.code.body(*index).is_some_and(|body| !body.is_async))
                .and_then(|index| image.code.compiled().entry(index, u64::MAX))
                .is_none()
        {
            return Err(AotAdmissionError::WrongEntry);
        }
        Ok(linked)
    }
}
