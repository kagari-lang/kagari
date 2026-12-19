//! Identity traversal of the owning ABI records.
use crate::call_contracts::interface::InterfaceCallContract;
use crate::exec_types::named::correspondence::normalization::{
    DefinitionNormalization, NormalizeDefinitions,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};

impl NormalizeDefinitions for InterfaceCallContract {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        Ok(InterfaceCallContract {
            interface: self.interface.normalize_definitions(mapper)?,
            method_slot: self.method_slot,
        })
    }
}

impl DefinitionReferences for InterfaceCallContract {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        self.interface.visit_definition_ids(visit, cancel)
    }
}
