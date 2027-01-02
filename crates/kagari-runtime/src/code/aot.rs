//! Admission of a trusted image and its binding assumptions.

use std::sync::Arc;

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::verify::VerifiedCompactProgram;
use kagari_exec::{
    jit::JitImage,
    native_bundle::{ReloadScope, UpdateMode},
};
use thiserror::Error;

use crate::compact::{jit::tier::CompileResult, patch::Error as PatchError};

use super::{
    Bindings, CompiledCode, Draft, LinkError, Published, compiled::CodePreparation,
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
    pub(super) batch: Arc<CompileResult>,
    pub(super) updates: UpdateMode,
    pub(super) scope: ReloadScope,
    pub(super) require_entry: bool,
}

impl Published {
    /// Both full replacements and bytecode patches need a mutable installation.
    pub(super) fn check_updates(&self) -> Result<(), LinkError> {
        if let CompiledCode::Aot(Some(mount)) = &self.revision.compiled
            && mount.updates == UpdateMode::Static
        {
            return Err(LinkError::StaticAotUpdate);
        }
        Ok(())
    }

    pub(super) fn update_code(&self) -> Result<CodePreparation<'_>, LinkError> {
        self.check_updates()?;
        match &self.revision.compiled {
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
        scope: ReloadScope,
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
        let linked = Self::install(
            product,
            HostInstallation::new(bindings.host),
            bindings.native,
            CodePreparation::Aot(Some(AotMount {
                batch: CompileResult::mounted(image),
                updates,
                scope,
                require_entry,
            })),
            cancel,
        )?;
        if require_entry && !linked.has_aot_entry() {
            return Err(AotAdmissionError::WrongEntry);
        }
        Ok(linked)
    }

    pub(crate) fn has_bundled_core(&self) -> bool {
        self.reload
            .native_bindings
            .as_ref()
            .is_some_and(|b| b.official_core.is_some())
    }

    pub(crate) fn native_change(
        &self,
        expected: [u8; 32],
        product: VerifiedCompactProgram,
        image: JitImage,
        updates: UpdateMode,
        scope: ReloadScope,
        cancel: &CancellationToken,
    ) -> Result<Draft, PatchError> {
        poll(cancel)?;
        let directory = self.directory()?;
        if !matches!(self.revision.compiled, CompiledCode::Aot(_))
            || updates != UpdateMode::Reloadable
        {
            return Err(LinkError::InvalidAotSuccessor("reloadable images required").into());
        }
        if directory.predecessor() != expected {
            return Err(LinkError::InvalidAotSuccessor("wrong predecessor").into());
        }
        if image.body_count() != product.program().functions.len() {
            return Err(LinkError::InvalidAotSuccessor("body table length").into());
        }
        let entry = product.program().entry;
        let require_entry = self.revision.compiled.requires_aot_entry();
        let verified = directory.successor(
            product,
            &scope,
            self.revision.code.natives.has_buffer(),
            cancel,
        )?;
        if entry.and_then(|id| verified.slots[id.index()]) != self.revision.entry() {
            return Err(LinkError::InvalidAotSuccessor("entry identity changed").into());
        }
        let code = CodePreparation::Aot(Some(AotMount {
            batch: CompileResult::mounted(image),
            updates,
            scope,
            require_entry,
        }));
        let draft = self.link_change(verified, directory, code, cancel)?;
        if require_entry && !draft.next.has_aot_entry() {
            return Err(LinkError::InvalidAotSuccessor("missing required entry").into());
        }
        poll(cancel)?;
        Ok(draft)
    }

    fn has_aot_entry(&self) -> bool {
        self.revision
            .entry()
            .and_then(|slot| self.revision.function(slot))
            .filter(|body| !body.is_async)
            .and_then(|body| body.aot.get())
            .is_some()
    }
}
