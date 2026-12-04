//! Visit identity references in the owning MIR records.
use crate::function::{BasicBlock, MirFunction, MirModule};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};

impl DefinitionReferences for MirModule {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        self.module_slots.visit_definition_ids(visit, cancel)?;
        self.external_types.visit_definition_ids(visit, cancel)?;
        self.native_targets.visit_definition_ids(visit, cancel)?;
        self.interface_instances
            .visit_definition_ids(visit, cancel)?;
        self.structures.visit_definition_ids(visit, cancel)?;
        self.enumerations.visit_definition_ids(visit, cancel)?;
        self.abi.visit_definition_ids(visit, cancel)?;
        self.functions.visit_definition_ids(visit, cancel)
    }
}

impl DefinitionReferences for MirFunction {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        self.semantic.visit_definition_ids(visit, cancel)?;
        self.instance.visit_definition_ids(visit, cancel)?;
        self.blocks.visit_definition_ids(visit, cancel)
    }
}

impl DefinitionReferences for BasicBlock {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        self.instructions.visit_definition_ids(visit, cancel)
    }
}
