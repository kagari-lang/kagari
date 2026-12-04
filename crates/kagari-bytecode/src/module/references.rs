//! Definition reference traversal for the owning records.
use crate::module::{
    BytecodeFunction, BytecodeModule, FunctionMetadata, FunctionRecord, InterfaceMethodSlot,
    InterfaceParentRecord, InterfaceResultAdapter, InterfaceTableRecord, InterfaceViewRecord,
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};

impl DefinitionReferences for BytecodeModule {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        self.module_slots.visit_definition_ids(visit, cancel)?;
        for value in &self.external_types {
            value.visit_definition_ids(visit, cancel)?;
        }
        self.path_declarations.visit_definition_ids(visit, cancel)?;
        for value0 in &self.native_imports {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        for value0 in &self.native_declarations {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        for value0 in &self.structures {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        for value0 in &self.enumerations {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        for value0 in &self.interface_tables {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        for value0 in &self.function_table {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        for value0 in &self.public_items {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        self.private_types.visit_definition_ids(visit, cancel)?;
        self.named_declarations
            .visit_definition_ids(visit, cancel)?;
        self.function_origins.visit_definition_ids(visit, cancel)?;
        for value0 in &self.trait_references {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        for value0 in &self.trait_contracts {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        for value0 in &self.functions {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        Ok(())
    }
}

impl DefinitionReferences for BytecodeFunction {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        if let Some(value0) = self.identity.as_ref() {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        self.metadata.visit_definition_ids(visit, cancel)?;
        for value0 in &self.instructions {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        Ok(())
    }
}

impl DefinitionReferences for FunctionMetadata {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        self.semantic.visit_definition_ids(visit, cancel)?;
        Ok(())
    }
}

impl DefinitionReferences for FunctionRecord {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        if let Some(value0) = self.identity.as_ref() {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        Ok(())
    }
}

impl DefinitionReferences for InterfaceTableRecord {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        if let Some(value0) = self.view.as_ref() {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        for value0 in &self.arguments {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        check_cancel(cancel)?;
        self.key.visit_definition_ids(visit, cancel)?;
        for value0 in &self.methods {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        for value0 in &self.parents {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        Ok(())
    }
}

impl DefinitionReferences for InterfaceParentRecord {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        self.interface.visit_definition_ids(visit, cancel)?;
        self.implementation.visit_definition_ids(visit, cancel)?;
        Ok(())
    }
}

impl DefinitionReferences for InterfaceViewRecord {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        self.interface.visit_definition_ids(visit, cancel)?;
        for value0 in &self.results {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        Ok(())
    }
}

impl DefinitionReferences for InterfaceResultAdapter {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        visit(&self.method)?;
        self.implementation.visit_definition_ids(visit, cancel)?;
        Ok(())
    }
}

impl DefinitionReferences for InterfaceMethodSlot {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        visit(&self.method)?;
        for value0 in &self.arguments {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        Ok(())
    }
}
