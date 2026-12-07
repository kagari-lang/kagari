//! Immutable evidence for a resource-bounded, fully checked bytecode graph.
use crate::{
    artifact::{ArtifactFingerprint, ArtifactValidationError, validate_program_resource_limits},
    program::{
        BytecodeProgram, ModuleRef, construction::UpdateCoverage, exports::ExportTarget,
        verify_graph,
    },
    suspension::{AwaitLiveness, ProgramSuspensions},
};
use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};

use kagari_exec::updates::demands::{Coverage, Publication};
use std::collections::HashMap;

#[derive(Debug, Clone)]
pub(crate) struct ProgramVerification {
    pub suspensions: ProgramSuspensions,
    pub exports: HashMap<DefinitionId, ExportTarget>,
    pub update_coverage: UpdateCoverage,
}

/// Verification belongs to these exact owned bytes, never a serialized flag or hash.
/// Clones preserve the evidence; extracting mutable code discards it.
///
/// ```compile_fail
/// use kagari_bytecode::program::verified::VerifiedBytecodeProgram;
/// fn mutate(program: &mut VerifiedBytecodeProgram) {
///     program.program().modules.clear();
/// }
/// ```
///
/// ```compile_fail
/// use kagari_bytecode::program::verified::VerifiedBytecodeProgram;
/// fn decode(bytes: &[u8]) -> VerifiedBytecodeProgram {
///     bincode::deserialize(bytes).unwrap()
/// }
/// ```
#[derive(Debug, Clone)]
pub struct VerifiedBytecodeProgram {
    product_identity: VerifiedProductIdentity,
    program: BytecodeProgram,
    verification: ProgramVerification,
}

/// Canonical product identity issued only after bytecode verification.
/// This certificate retains neither executable bytes nor execution authority. Its
/// fingerprint is a consistency check, not authentication of source authorship.
/// Equivalent verified portable products have the same canonical identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerifiedProductIdentity {
    fingerprint: ArtifactFingerprint,
}

impl VerifiedProductIdentity {
    pub(crate) fn fingerprint(self) -> ArtifactFingerprint {
        self.fingerprint
    }
}

impl VerifiedBytecodeProgram {
    pub fn product_identity(&self) -> VerifiedProductIdentity {
        self.product_identity
    }

    /// Verify editable bytecode and retain the exact program and its evidence.
    pub fn new(
        program: BytecodeProgram,
        cancel: &CancellationToken,
    ) -> Result<Self, ArtifactValidationError> {
        validate_program_resource_limits(&program, cancel)?;
        let verification =
            verify_graph(&program, cancel).map_err(ArtifactValidationError::Bytecode)?;
        Self::from_verified(program, verification, cancel)
    }

    // Only bytecode-owned validation may retain evidence without repeating it.
    pub(crate) fn from_verified(
        program: BytecodeProgram,
        verification: ProgramVerification,
        cancel: &CancellationToken,
    ) -> Result<Self, ArtifactValidationError> {
        let product_identity = VerifiedProductIdentity {
            fingerprint: ArtifactFingerprint::checked_program(&program, cancel)?,
        };
        Ok(Self {
            product_identity,
            program,
            verification,
        })
    }

    pub fn suspensions(&self, module: ModuleRef) -> Option<&[Vec<AwaitLiveness>]> {
        self.verification
            .suspensions
            .get(module.index())
            .map(Vec::as_slice)
    }

    /// Exact slots for retained public leaves and the separate entry in this Program.
    /// A matching declaration name does not make a slot valid in another Program.
    pub fn export_targets(&self) -> &HashMap<DefinitionId, ExportTarget> {
        &self.verification.exports
    }

    /// Checked candidate products. Installed native callback evidence belongs to Runtime.
    pub fn update_coverage(&self) -> Coverage<'_> {
        Coverage {
            publication: Publication::Evidence(&self.program().update_evidence),
            methods: &self.verification.update_coverage.methods,
            constructions: &self.verification.update_coverage.constructions,
            layouts: &self.verification.update_coverage.layouts,
            natives: &[],
        }
    }

    pub fn program(&self) -> &BytecodeProgram {
        &self.program
    }

    /// Copy editable records without the verification seal.
    pub fn to_unverified(&self) -> BytecodeProgram {
        self.program.clone()
    }

    /// Extract editable records without the verification seal.
    pub fn into_unverified(self) -> BytecodeProgram {
        self.program
    }
}
