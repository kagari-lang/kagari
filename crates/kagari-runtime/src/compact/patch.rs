//! Pin executable bindings and the compiler's borrowed contract directory
//! together until the draft has been prepared.
use super::{LinkError, Update};
use crate::code::{Published, patch::Binary};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::{
    patch::{self, Authority, Directory, Patch},
    verify::VerifiedCompactProgram,
};
use kagari_exec::{
    jit::JitImage,
    native_bundle::{ReloadScope, UpdateMode},
};
use std::collections::HashSet;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error(transparent)]
    Patch(#[from] patch::Error),
    #[error(transparent)]
    Link(#[from] LinkError),
}

/// The draft can outlive the SDK lock. Commit checks this exact predecessor.
pub struct PatchBase(pub(crate) Published);

impl PatchBase {
    pub fn directory(&self) -> Result<&Directory, LinkError> {
        self.0.directory()
    }

    /// Provider selection is inherited from the pinned installation.
    pub fn has_bundled_core(&self) -> bool {
        self.0.has_bundled_core()
    }

    /// Stage a complete verified replacement without changing the installation.
    ///
    /// # Safety
    /// The image must implement this exact verified product, mode and scope,
    /// uphold the synchronous ABI and stack bounds, and own its code for the
    /// duration of every derived lease. Filter installed adapters first.
    pub unsafe fn prepare_aot(
        self,
        expected: [u8; 32],
        product: VerifiedCompactProgram,
        image: JitImage,
        updates: UpdateMode,
        scope: ReloadScope,
        cancel: &CancellationToken,
    ) -> Result<Update, Error> {
        self.0
            .native_change(expected, product, image, updates, scope, cancel)
            .map(Update)
    }

    /// Admit a compiler-authored change. The Host provides independent
    /// writable-module, direct dependency, relationship and lexical grant evidence.
    pub fn prepare(
        self,
        patch: Patch,
        approval: &impl Authority,
        cancel: &CancellationToken,
    ) -> Result<Update, Error> {
        self.0.prepare_change(patch, approval, cancel).map(Update)
    }

    /// Verify an independent byte stream. Only the listed modules may
    /// change and the input cannot authorize new lexical access.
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
