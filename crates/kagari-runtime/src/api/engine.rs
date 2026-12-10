pub(crate) mod registration;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{program::ModuleRef, verify::VerifiedCompactProgram};
use kagari_exec::native::NativeCompilationProduct;

use crate::{
    code::{
        Bindings, LinkError, StagedProgram,
        aot::{AotAdmissionError, LinkInput},
    },
    compact::jit::{JitPreparation, JitPreparationConfig},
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
}

impl Engine {
    pub(crate) fn new(bindings: Bindings) -> Self {
        Self {
            linker: ModuleLinker { bindings },
            pages: PagePool::default(),
            jit: JitPreparationConfig::default(),
        }
    }

    /// Prepare supported synchronous bodies when linking or staging updates.
    pub fn with_jit(mut self, backend: Arc<dyn JitPreparation>) -> Self {
        self.jit.backend = Some(backend);
        self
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

    fn link_verified(
        &self,
        product: VerifiedCompactProgram,
        cancel: &CancellationToken,
    ) -> Result<StagedProgram, LinkError> {
        StagedProgram::link_initial(product.into(), self.linker.installed(), &self.jit, cancel)
    }

    /// Link an exact verified image and its native artifact entry against this
    /// engine's installed providers. Its entry must execute natively.
    ///
    /// # Safety
    /// The caller must trust the native code and its dependencies and establish
    /// that the code implements this exact product's entry and Compact ABI
    /// without unwinding. The supplied code owner must keep the entry and its
    /// dependencies live and immutable. Metadata checks do not authenticate code.
    pub unsafe fn link_native_entry(
        &self,
        product: VerifiedCompactProgram,
        owner: ModuleRef,
        native: NativeCompilationProduct,
        cancel: &CancellationToken,
    ) -> Result<Program, AotAdmissionError> {
        // SAFETY: the caller attests to the exact product and native ABI.
        let input = unsafe { LinkInput::trusted_aot(product, owner, native, cancel) }?;
        let linked = input.link_native_entry(self.linker.installed(), cancel)?;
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
