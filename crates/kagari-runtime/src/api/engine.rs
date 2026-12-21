pub(crate) mod registration;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::verify::VerifiedCompactProgram;
use kagari_exec::{jit::JitImage, native_bundle::UpdateMode};

use crate::{
    code::{Bindings, LinkError, StagedProgram, aot::AotAdmissionError},
    compact::jit::{JitPreparation, JitPreparationConfig, JitPreparationError},
    heap::page::PagePool,
};

use super::program::Program;

/// One immutable provider installation and a pool of vacant pages, not an actor
/// or a source compilation session. Linked programs may outlive the engine.
#[derive(Default)]
pub struct Engine {
    linker: ModuleLinker,
    pages: PagePool,
    jit: JitPreparationConfig,
    require_patch: bool,
}

impl Engine {
    pub(crate) fn new(bindings: Bindings) -> Self {
        Self {
            linker: ModuleLinker { bindings },
            pages: PagePool::default(),
            jit: JitPreparationConfig::default(),
            require_patch: false,
        }
    }

    /// Prepare supported synchronous bodies when linking or staging updates.
    pub fn with_jit(mut self, backend: Arc<dyn JitPreparation>) -> Self {
        self.jit = JitPreparationConfig::eager(backend, self.jit.require_entry);
        self
    }

    /// Begin in the interpreter and compile frequently invoked bodies on
    /// one shared worker. Returns an error if the worker cannot start.
    /// Required-entry configurations always prepare eagerly.
    pub fn with_tiered_jit(
        mut self,
        backend: Arc<dyn JitPreparation>,
    ) -> Result<Self, JitPreparationError> {
        self = self.with_jit(backend);
        self.jit.enable_tiering()?;
        Ok(self)
    }

    /// Require native code for the normal artifact entry at link and update.
    /// Other bodies need not have a native entry.
    pub fn require_jit_entry(mut self) -> Self {
        self.jit.require_entry = true;
        self
    }

    /// Link verified code against this engine's installed providers.
    pub fn link(
        &self,
        product: VerifiedCompactProgram,
        cancel: &CancellationToken,
    ) -> Result<Program, LinkError> {
        let linked = self.link_verified(product, cancel)?;
        Ok(Program::new(linked, self.pages.clone()))
    }

    /// Reject installations that cannot accept independent patches.
    pub fn require_patch_support(mut self) -> Self {
        self.require_patch = true;
        self
    }

    fn link_verified(
        &self,
        product: VerifiedCompactProgram,
        cancel: &CancellationToken,
    ) -> Result<StagedProgram, LinkError> {
        let linked =
            StagedProgram::link_initial(product, self.linker.installed(), &self.jit, cancel)?;
        if self.require_patch {
            linked.directory()?;
        }
        Ok(linked)
    }

    /// Whether a trusted offline body may assume the exact bundled Core adapters.
    /// Individual imports are still authorized by the ordinary linker.
    pub fn has_bundled_core(&self) -> bool {
        self.linker
            .bindings
            .native
            .as_ref()
            .is_some_and(|bindings| bindings.official_core.is_some())
    }

    /// Link a verified product with its exact AOT image and installed providers.
    /// JIT preparation is not used for this lineage. If `require_entry` is set,
    /// the normal entry must be compiled and cannot be scheduled or replaced by
    /// a bytecode-only update. Other bodies may run in the interpreter.
    ///
    /// Static installations reject all script updates regardless of entry policy.
    ///
    /// # Safety
    /// The caller must validate the update mode and the image against this exact product, and trust
    /// every populated entry and its dependencies to implement the Compact
    /// machine ABI and verified body semantics, including safepoints, stack
    /// bounds, and no unwind. The image owner must keep them live and immutable.
    /// Runtime checks table size and required entry presence, not code provenance.
    pub unsafe fn link_aot(
        &self,
        product: VerifiedCompactProgram,
        image: JitImage,
        updates: UpdateMode,
        require_entry: bool,
        cancel: &CancellationToken,
    ) -> Result<Program, AotAdmissionError> {
        let linked = StagedProgram::link_aot(
            product,
            image,
            updates,
            require_entry,
            self.linker.installed(),
            cancel,
        )?;
        if self.require_patch {
            linked.directory()?;
        }
        Ok(Program::new(linked, self.pages.clone()))
    }
}

/// Resolve artifact requirements against the sealed Rust installation. The
/// verified product contributes no registrations; successors keep this authority
/// through the existing staged-program lineage.
#[derive(Default)]
struct ModuleLinker {
    bindings: Bindings,
}

impl ModuleLinker {
    fn installed(&self) -> Bindings {
        Bindings {
            host: self.bindings.host.as_ref().map(Arc::clone),
            native: self.bindings.native.as_ref().map(Arc::clone),
        }
    }
}
