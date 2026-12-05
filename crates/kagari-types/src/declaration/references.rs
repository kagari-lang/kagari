//! Scoped identity traversal for semantic declaration headers.

use super::{
    AssociatedConstDef, AssociatedTypeDef, AssociatedTypeFamily, FieldDef, FnDecl, FnSignatureCore,
    ImplDecl, Param, TraitDef, TypeDef, VariantDef,
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};

impl DefinitionReferences for FnSignatureCore {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        for parameter in &self.generic_params {
            parameter.visit_definition_ids(visit, cancel)?;
        }
        for bound in &self.bounds {
            bound.visit_definition_ids(visit, cancel)?;
        }
        for param in &self.params {
            param.visit_definition_ids(visit, cancel)?;
        }
        self.return_type.visit_definition_ids(visit, cancel)
    }
}

impl DefinitionReferences for FnDecl {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        self.signature.visit_definition_ids(visit, cancel)
    }
}

impl DefinitionReferences for Param {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        self.ty.visit_definition_ids(visit, cancel)
    }
}

impl DefinitionReferences for TypeDef {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        for parameter in &self.generic_params {
            parameter.visit_definition_ids(visit, cancel)?;
        }
        for bound in &self.bounds {
            bound.visit_definition_ids(visit, cancel)?;
        }
        for field in &self.fields {
            field.visit_definition_ids(visit, cancel)?;
        }
        for variant in &self.variants {
            variant.visit_definition_ids(visit, cancel)?;
        }
        Ok(())
    }
}

impl DefinitionReferences for FieldDef {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        self.ty.visit_definition_ids(visit, cancel)
    }
}

impl DefinitionReferences for VariantDef {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        for ty in &self.payload {
            ty.visit_definition_ids(visit, cancel)?;
        }
        Ok(())
    }
}

impl DefinitionReferences for TraitDef {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        if let Some(adapter) = &self.conversion_adapter {
            adapter.visit_definition_ids(visit, cancel)?;
        }
        for constant in &self.associated_consts {
            constant.visit_definition_ids(visit, cancel)?;
        }
        for supertrait in &self.supertraits {
            supertrait.visit_definition_ids(visit, cancel)?;
        }
        for parameter in &self.generic_params {
            parameter.visit_definition_ids(visit, cancel)?;
        }
        for bound in &self.bounds {
            bound.visit_definition_ids(visit, cancel)?;
        }
        for method in &self.methods {
            method.visit_definition_ids(visit, cancel)?;
        }
        for associated_type in &self.associated_types {
            associated_type.visit_definition_ids(visit, cancel)?;
        }
        Ok(())
    }
}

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
        self.methods.visit_definition_ids(visit, cancel)
    }
}

impl DefinitionReferences for AssociatedConstDef {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        visit(&self.declaration)?;
        self.ty.visit_definition_ids(visit, cancel)
    }
}

impl DefinitionReferences for AssociatedTypeDef {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        for parameter in &self.generic_params {
            parameter.visit_definition_ids(visit, cancel)?;
        }
        for bound in &self.parameter_bounds {
            bound.visit_definition_ids(visit, cancel)?;
        }
        check_cancel(cancel)?;
        visit(&self.declaration)?;
        for bound in &self.bounds {
            bound.visit_definition_ids(visit, cancel)?;
        }
        Ok(())
    }
}

impl DefinitionReferences for AssociatedTypeFamily {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        visit(&self.declaration)?;
        for parameter in &self.generic_params {
            parameter.visit_definition_ids(visit, cancel)?;
        }
        for bound in &self.bounds {
            bound.visit_definition_ids(visit, cancel)?;
        }
        self.value.visit_definition_ids(visit, cancel)
    }
}
