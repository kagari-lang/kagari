//! Admission and lifetime of one Compact native artifact entry on an exact code lease.
#[cfg(test)]
mod tests;

use super::{Bindings, BodyIndex, CodeLease, LinkError, StagedProgram};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    compact::{
        native::{MetadataError, bundle, validate},
        verify::VerifiedCompactProgram,
    },
    program::ModuleRef,
};
use kagari_exec::{
    abi::{
        native::ExecutableEntryPoint,
        version::{KAGARI_RUNTIME_ABI_VERSION, KAGARI_RUNTIME_HELPER_ABI_VERSION},
    },
    native::NativeCompilationProduct,
};
use thiserror::Error;

/// The linker consumes the verifier seal and, when present, its admitted AOT
/// entry as one move-only input. There is no operation to replace the seal or
/// attach an object to an already linked image by stable slot.
#[derive(Debug)]
pub(in crate::kernel) struct LinkInput {
    program: VerifiedCompactProgram,
    aot: Option<PendingMount>,
}

/// A trusted native entry did not pass exact-image admission or linking.
#[derive(Debug, Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum AotAdmissionError {
    #[error("AOT entry owner mismatch: verified {expected:?}, reported {actual:?}")]
    WrongOwner {
        expected: ModuleRef,
        actual: ModuleRef,
    },

    #[error("AOT entry does not name a closed named Compact body")]
    NotNamed,

    #[error("native body does not match the verified Compact artifact entry")]
    WrongEntry,

    #[error("AOT artifact has no resolved Compact entry or uses an incompatible native ABI")]
    InvalidEntry,

    #[error(transparent)]
    Metadata(#[from] MetadataError),

    #[error(transparent)]
    Link(#[from] LinkError),
}

impl From<VerifiedCompactProgram> for LinkInput {
    fn from(program: VerifiedCompactProgram) -> Self {
        Self { program, aot: None }
    }
}

impl LinkInput {
    /// Admit native code for the normal entry of this exact executable before linking.
    /// This checks metadata correspondence, not the native bytes or publisher.
    ///
    /// # Safety
    /// The caller must have established trust in the native image and its
    /// dependencies, and exact code correspondence to this verified product
    /// (for a DLL bundle, via the trusted loader and both content digests).
    /// The code must implement the Compact native ABI without unwinding and its
    /// owner must keep the immutable entry and dependencies live on this host.
    pub(in crate::kernel) unsafe fn trusted_aot(
        program: VerifiedCompactProgram,
        owner: ModuleRef,
        native: NativeCompilationProduct,
        cancel: &CancellationToken,
    ) -> Result<Self, AotAdmissionError> {
        cancel.check().map_err(|_| MetadataError::Cancelled)?;
        let id = native.artifact.function;
        let expected = program
            .owner_module(id)
            .ok_or(MetadataError::UnknownFunction(id))?;
        if owner != expected {
            return Err(AotAdmissionError::WrongOwner {
                expected,
                actual: owner,
            });
        }
        let body = program.function(id).expect("verified owner has a body");
        if !body.identity.arguments.is_empty()
            || body.identity.generated.is_some()
            || body.identity.named_declaration().is_none()
        {
            return Err(AotAdmissionError::NotNamed);
        }
        if body.identity.named_declaration() != program.program().exports.entry.as_ref() {
            return Err(AotAdmissionError::WrongEntry);
        }
        let code = &native.artifact.code;
        if !matches!(&code.entry, ExecutableEntryPoint::Native { symbol, address }
            if *address != 0 && *symbol == bundle::symbol(id))
            || code.runtime_abi_version != KAGARI_RUNTIME_ABI_VERSION
            || code.runtime_helper_abi_version != KAGARI_RUNTIME_HELPER_ABI_VERSION
            || u32::from(code.target.pointer_width) != usize::BITS
        {
            return Err(AotAdmissionError::InvalidEntry);
        }
        validate(&program, id, &native.artifact, cancel)?;
        Ok(Self {
            program,
            aot: Some(PendingMount(native)),
        })
    }

    /// Link with the caller's installed providers, then check relocation from
    /// the normal artifact entry's dispatch slot to the attested exact body.
    pub(in crate::kernel) fn link_native_entry(
        self,
        bindings: Bindings,
        cancel: &CancellationToken,
    ) -> Result<StagedProgram, AotAdmissionError> {
        let linked = StagedProgram::link_input(self, bindings, cancel)?;
        let image = &linked.image;
        let body = image
            .entry()
            .and_then(|slot| image.body_index(slot))
            .ok_or(AotAdmissionError::WrongEntry)?;
        let mount = image
            .code
            .mounted_aot()
            .ok_or(AotAdmissionError::WrongEntry)?;
        mount
            .resolve(&image.code, body)
            .map_err(|_| AotAdmissionError::WrongEntry)?;
        Ok(linked)
    }

    pub(super) fn into_parts(self) -> (VerifiedCompactProgram, Option<PendingMount>) {
        (self.program, self.aot)
    }
}

#[derive(Debug)]
pub(super) struct PendingMount(NativeCompilationProduct);

impl PendingMount {
    pub(super) fn mount(self, image_id: u64) -> Box<MountedAot> {
        // Link order preserves the exact verified body table. This does not
        // pass through the stable named dispatch slots, even for named entries.
        let body = BodyIndex::from_wire(self.0.artifact.function);
        Box::new(MountedAot {
            image_id,
            body,
            native: self.0,
        })
    }
}

#[derive(Debug)]
pub(in crate::kernel) struct MountedAot {
    image_id: u64,
    body: BodyIndex,
    native: NativeCompilationProduct,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub(in crate::kernel) enum AotSelectionError {
    #[error("mounted AOT entry belongs to a different code generation")]
    WrongImage,

    #[error("mounted AOT entry belongs to a different body in this generation")]
    WrongBody,
}

impl CodeLease {
    pub(in crate::kernel) fn mounted_aot(&self) -> Option<&MountedAot> {
        self.aot.as_deref()
    }
}

impl MountedAot {
    pub(in crate::kernel) fn body(&self) -> BodyIndex {
        self.body
    }

    /// Authorize a descriptor only for the exact body already selected by the
    /// caller. A named slot or matching word PCs are not generation proofs.
    pub(in crate::kernel) fn resolve(
        &self,
        code: &CodeLease,
        body: BodyIndex,
    ) -> Result<&NativeCompilationProduct, AotSelectionError> {
        if code.image_id() != self.image_id {
            return Err(AotSelectionError::WrongImage);
        }
        if body != self.body {
            return Err(AotSelectionError::WrongBody);
        }
        Ok(&self.native)
    }
}
