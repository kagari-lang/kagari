use std::sync::Arc;

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::compact::verify::VerifiedCompactProgram;

use crate::kernel::{
    code::{Bindings, LinkError, StagedProgram},
    heap::page::PagePool,
};

use super::program::Program;

/// One immutable provider installation and a pool of vacant pages, not an actor
/// or a source compilation session. Linked programs may outlive the engine.
#[derive(Default)]
pub(in crate::kernel) struct Engine {
    bindings: Bindings,
    pages: PagePool,
}

impl Engine {
    pub(in crate::kernel) fn new(bindings: Bindings) -> Self {
        Self {
            bindings,
            pages: PagePool::default(),
        }
    }

    pub(in crate::kernel) fn link(
        &self,
        product: VerifiedCompactProgram,
        cancel: &CancellationToken,
    ) -> Result<Program, LinkError> {
        let installed = Bindings {
            host: self.bindings.host.as_ref().map(Arc::clone),
            native: self.bindings.native.as_ref().map(Arc::clone),
        };
        let linked = StagedProgram::link_with_bindings(product, installed, cancel)?;
        Ok(Program::new(linked, self.pages.clone()))
    }
}
