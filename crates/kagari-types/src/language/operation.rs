//! Symbolic operation dependencies without a selected executable binding.

use crate::ty::{
    NominalTy, Ty,
    substitution::{MAX_TYPE_NODES, TypeSubstitution, TypeTransformError},
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct NativeCallableRequirement {
    pub receiver: Ty,
    pub interface: NominalTy,
    pub member: DefinitionId,
    pub arguments: Vec<Ty>,
}

impl NativeCallableRequirement {
    pub fn apply(
        &self,
        substitution: &TypeSubstitution<'_>,
        cancel: &CancellationToken,
    ) -> Result<Self, TypeTransformError> {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        if self.arguments.len() > MAX_TYPE_NODES {
            return Err(TypeTransformError::LimitExceeded);
        }
        Ok(Self {
            receiver: substitution.apply(&self.receiver, cancel)?,
            interface: substitution.apply_nominal(&self.interface, cancel)?,
            member: self.member.clone(),
            arguments: self
                .arguments
                .iter()
                .map(|ty| substitution.apply(ty, cancel))
                .collect::<Result<_, _>>()?,
        })
    }
}

impl DefinitionReferences for NativeCallableRequirement {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        if self.arguments.len() > MAX_TYPE_NODES {
            return Err(DefinitionReferenceError::LimitExceeded);
        }
        self.receiver.visit_definition_ids(visit, cancel)?;
        self.interface.visit_definition_ids(visit, cancel)?;
        check_cancel(cancel)?;
        visit(&self.member)?;
        self.arguments.visit_definition_ids(visit, cancel)
    }
}
