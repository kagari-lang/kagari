//! Reference traversal of native module declarations.
use crate::declarations::module::{ImplDecl, ModuleDecl};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};

impl DefinitionReferences for ImplDecl {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        self.generic_params.visit_definition_ids(visit, cancel)?;
        self.bounds.visit_definition_ids(visit, cancel)?;
        if let Some(interface) = &self.trait_type {
            interface.visit_definition_ids(visit, cancel)?;
        }
        self.for_type.visit_definition_ids(visit, cancel)?;
        self.methods.visit_definition_ids(visit, cancel)?;
        Ok(())
    }
}

impl DefinitionReferences for ModuleDecl {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        self.types.visit_definition_ids(visit, cancel)?;
        for (id, operation) in &self.path_operations {
            visit(id)?;
            operation.visit_definition_ids(visit, cancel)?;
        }
        self.paths.visit_definition_ids(visit, cancel)?;
        for id in self.exports.values() {
            check_cancel(cancel)?;
            visit(id)?;
        }
        self.traits.visit_definition_ids(visit, cancel)?;
        self.implementations.visit_definition_ids(visit, cancel)?;
        self.functions.visit_definition_ids(visit, cancel)?;
        for (id, body) in &self.script_bodies {
            visit(id)?;
            body.visit_definition_ids(visit, cancel)?;
        }
        for id in &self.private_functions {
            check_cancel(cancel)?;
            visit(id)?;
        }
        for id in self.documentation.keys() {
            check_cancel(cancel)?;
            visit(id)?;
        }
        for (id, requirements) in &self.callable_requirements {
            check_cancel(cancel)?;
            visit(id)?;
            requirements.visit_definition_ids(visit, cancel)?;
        }
        for (id, ty) in &self.concrete_results {
            check_cancel(cancel)?;
            visit(id)?;
            ty.visit_definition_ids(visit, cancel)?;
        }
        Ok(())
    }
}
