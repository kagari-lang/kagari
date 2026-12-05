//! Reference traversal of semantic types and generic constraints.
use crate::ty::{
    GenericBound, GenericParam, NominalTy, Ty,
    binder::{BinderOwner, TupleBinderRole},
    shape,
    substitution::TypeTransformError,
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};

impl From<TypeTransformError> for DefinitionReferenceError {
    fn from(error: TypeTransformError) -> Self {
        match error {
            TypeTransformError::Cancelled => Self::Cancelled,
            TypeTransformError::LimitExceeded => Self::LimitExceeded,
            TypeTransformError::InvalidContract => Self::InvalidContract,
        }
    }
}

impl DefinitionReferences for Ty {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        shape::validate(self, Some(cancel))?;
        let mut pending = vec![self];
        while let Some(ty) = pending.pop() {
            check_cancel(cancel)?;
            match ty {
                Self::Host(id) | Self::SelfType(id) => visit(id)?,
                Self::Parameter { owner, .. } => owner.visit_definition_ids(visit, cancel)?,
                Self::Struct(ty) | Self::NativeObject(ty) | Self::Enum(ty) | Self::Trait(ty) => {
                    visit(&ty.declaration)?;
                    for member in ty.associated_types.keys() {
                        check_cancel(cancel)?;
                        visit(member)?;
                    }
                    pending.extend(&ty.arguments);
                    pending.extend(ty.associated_types.values());
                }
                Self::Projection {
                    arguments,
                    receiver,
                    interface,
                    member,
                } => {
                    visit(member)?;
                    visit(&interface.declaration)?;
                    for member in interface.associated_types.keys() {
                        check_cancel(cancel)?;
                        visit(member)?;
                    }
                    pending.push(receiver);
                    pending.extend(arguments);
                    pending.extend(&interface.arguments);
                    pending.extend(interface.associated_types.values());
                }
                Self::Tuple(types) => pending.extend(types),
                Self::Array(ty) | Self::Range(ty, _) => pending.push(ty),

                Self::Function { params, result } => {
                    pending.extend(params);
                    pending.push(result);
                }
                Self::Builtin(_) => {}
            }
        }
        Ok(())
    }
}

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
        self.validate()?;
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
        self.owner.validate_position(self.position)?;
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
