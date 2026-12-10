//! Identity traversal of the owning ABI records.
use crate::exec_types::named::correspondence::normalization::{
    DefinitionNormalization, NormalizeDefinitions,
};
use crate::native_import::callables::NativeCallableApplication;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};

impl NormalizeDefinitions for NativeCallableApplication {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        Ok(NativeCallableApplication {
            origin: self.origin.clone(),
            requirement: self.requirement.normalize_definitions(mapper)?,
            instance: self.instance.normalize_definitions(mapper)?,
            implementation: self.implementation.normalize_definitions(mapper)?,
            signature: self.signature.normalize_definitions(mapper)?,
            effects: self.effects,
        })
    }
}

impl DefinitionReferences for NativeCallableApplication {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        self.requirement.visit_definition_ids(visit, cancel)?;
        self.instance.visit_definition_ids(visit, cancel)?;
        self.implementation.visit_definition_ids(visit, cancel)?;
        self.signature.visit_definition_ids(visit, cancel)?;
        Ok(())
    }
}
