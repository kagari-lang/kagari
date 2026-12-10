//! Identity traversal of the owning ABI records.
use crate::call_contracts::interface::{
    InterfaceCallContract, InterfaceMethodSignature, TypeNormalization,
};
use crate::exec_types::named::correspondence::normalization::{
    DefinitionNormalization, NormalizeDefinitions, map_sequence,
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
            constructions: self
                .constructions
                .iter()
                .map(|value| value.normalize_definitions(mapper))
                .collect::<Result<_, _>>()?,
            normalizations: map_sequence(&self.normalizations, |fact| {
                Ok(TypeNormalization {
                    source: fact.source.normalize_definitions(mapper)?,
                    result: fact.result.normalize_definitions(mapper)?,
                })
            })?,
            receiver: self
                .receiver
                .as_ref()
                .map(|value| (value).normalize_definitions(mapper))
                .transpose()?,
            operations: map_sequence(&self.operations, |value| {
                (value).normalize_definitions(mapper)
            })?,
            interface: self.interface.normalize_definitions(mapper)?,
            method_slot: self.method_slot,
            arguments: map_sequence(&self.arguments, |value| {
                (value).normalize_definitions(mapper)
            })?,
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
        for construction in &self.constructions {
            construction.visit_definition_ids(visit, cancel)?;
        }
        for fact in &self.normalizations {
            fact.source.visit_definition_ids(visit, cancel)?;
            fact.result.visit_definition_ids(visit, cancel)?;
        }
        if let Some(value0) = self.receiver.as_ref() {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        for value0 in &self.operations {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        self.interface.visit_definition_ids(visit, cancel)?;
        for value0 in &self.arguments {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        Ok(())
    }
}

impl NormalizeDefinitions for InterfaceMethodSignature {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        Ok(InterfaceMethodSignature {
            has_receiver: self.has_receiver,
            params: map_sequence(&self.params, |value| (value).normalize_definitions(mapper))?,
            result: self.result.normalize_definitions(mapper)?,
            bounds: map_sequence(&self.bounds, |value| (value).normalize_definitions(mapper))?,
        })
    }
}

impl DefinitionReferences for InterfaceMethodSignature {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        for value0 in &self.params {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        self.result.visit_definition_ids(visit, cancel)?;
        for value0 in &self.bounds {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        Ok(())
    }
}
