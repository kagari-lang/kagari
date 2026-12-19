//! Pin executable bindings and the compiler's borrowed contract directory
//! together. This integration is restricted to the private VM pilot through H5.
use kagari_bytecode::patch;
use thiserror::Error;

use super::LinkError;
#[cfg(feature = "patch-tests")]
use {
    super::Update,
    crate::code::{StagedProgram, patch::Binary},
    kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity},
    kagari_bytecode::patch::{Authority, Directory, Patch},
    std::collections::HashSet,
};

#[derive(Debug, Error)]
pub enum Error {
    #[error(transparent)]
    Patch(#[from] patch::Error),
    #[error(transparent)]
    Link(#[from] LinkError),
}

/// The draft can outlive the SDK lock. Commit checks this exact predecessor.
#[cfg(feature = "patch-tests")]
pub struct PatchBase(pub(crate) StagedProgram);

#[cfg(feature = "patch-tests")]
impl PatchBase {
    pub fn directory(&self) -> Result<&Directory, LinkError> {
        self.0.directory()
    }

    pub fn prepare(
        self,
        patch: Patch,
        approval: &impl Authority,
        cancel: &CancellationToken,
    ) -> Result<Update, Error> {
        self.0.prepare_change(patch, approval, cancel).map(Update)
    }

    pub fn prepare_bytes(
        self,
        bytes: &[u8],
        owners: &HashSet<ModuleIdentity>,
        cancel: &CancellationToken,
    ) -> Result<Update, Error> {
        Binary {
            base: &self.0,
            owners,
        }
        .prepare(bytes, cancel)
        .map(Update)
    }
}
