//! Editable whole-Program records retain root and exports through transformations.

use crate::function::MirModule;
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        ModuleIdentity,
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};
use kagari_contract::{exports::ProgramExports, updates::UpdateEvidence};

/// Whole-program MIR facts without verification evidence.
#[derive(Debug, Clone)]
pub struct MirProgram {
    pub root: ModuleIdentity,
    pub modules: Vec<MirModule>,
    pub exports: ProgramExports,
    pub update_evidence: UpdateEvidence,
}

impl DefinitionReferences for MirProgram {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        for module in &self.modules {
            module.visit_definition_ids(visit, cancel)?;
        }
        self.exports.visit_definition_ids(visit, cancel)?;
        self.update_evidence.visit_definition_ids(visit, cancel)
    }
}
