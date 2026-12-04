//! Reference traversal of semantic types and generic constraints.
use crate::ty::{
    GenericBound, GenericParam, NominalTy,
    binder::{BinderOwner, TupleBinderRole},
    identity::IdentityTransformError,
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};

impl DefinitionReferences for NominalTy {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        visit(&self.declaration)?;
        for value0 in &self.arguments {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        for (key0, value0) in &self.associated_types {
            check_cancel(cancel)?;
            visit(key0)?;
            (value0).visit_definition_ids(visit, cancel)?;
        }
        Ok(())
    }
}

impl DefinitionReferences for BinderOwner {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        self.validate().map_err(IdentityTransformError::from)?;
        match self {
            Self::Authored(id) => visit(id),
            Self::Tuple(tuple) => {
                let root = DefinitionId::root(tuple.module.clone())
                    .map_err(|_| DefinitionReferenceError::LimitExceeded)?;
                visit(&root)?;
                if let TupleBinderRole::Wrapper(member) = &tuple.role {
                    check_cancel(cancel)?;
                    visit(member)?;
                }
                Ok(())
            }
        }
    }
}

impl DefinitionReferences for GenericParam {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        self.owner
            .validate_position(self.position)
            .map_err(IdentityTransformError::from)?;
        self.owner.visit_definition_ids(visit, cancel)
    }
}

impl DefinitionReferences for GenericBound {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        self.ty.visit_definition_ids(visit, cancel)?;
        for value0 in &self.constraints {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        Ok(())
    }
}
