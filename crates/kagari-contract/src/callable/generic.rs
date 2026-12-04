//! Binder scope of a shared executable body, separate from its concrete owner.
use crate::types::ConcreteFunctionIdentity;
use crate::types::identity::last_segment;
use kagari_common::{cancellation::CancellationToken, identity::DefinitionKind};
use kagari_types::{
    declaration::verify::{native_bounds_valid, types_in_scope},
    ty::{
        GenericBound, GenericParam, Ty,
        binder::{BinderOwner, TupleBinderRole},
    },
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenericBody {
    pub parameters: Vec<GenericParam>,
    pub bounds: Vec<GenericBound>,
}

impl GenericBody {
    /// Check binder scope, not generated-body authority. Adapter and wrapper
    /// verification must independently establish the exact tuple owner.
    pub fn valid(&self, identity: &ConcreteFunctionIdentity, cancel: &CancellationToken) -> bool {
        let Some(first) = self.parameters.first() else {
            return false;
        };
        let owners_valid = match &first.owner {
            BinderOwner::Authored(_) => self.parameters.iter().enumerate().all(|(index, param)| {
                param.position == index
                    && param.owner.authored().is_some_and(|owner| {
                        identity
                            .enclosing_declaration()
                            .is_some_and(|id| owner.contains(id))
                            && last_segment(owner).is_some_and(|part| {
                                matches!(
                                    part.kind,
                                    DefinitionKind::Function | DefinitionKind::Method
                                )
                            })
                    })
            }),
            BinderOwner::Tuple(tuple) => {
                tuple.module == *identity.declaration.module()
                    && !matches!(tuple.role, TupleBinderRole::Table)
                    && identity.arguments.is_empty()
                    && tuple_parameters_match(&self.parameters, &first.owner)
            }
        };
        owners_valid && native_bounds_valid(&self.bounds, &self.parameters, cancel)
    }

    pub fn types_valid<'a>(
        &self,
        types: impl IntoIterator<Item = &'a Ty>,
        cancel: &CancellationToken,
    ) -> bool {
        types_in_scope(types, &self.parameters, cancel)
    }
}

pub(crate) fn tuple_parameters_match(parameters: &[GenericParam], owner: &BinderOwner) -> bool {
    matches!(owner, BinderOwner::Tuple(tuple) if tuple.arity as usize == parameters.len())
        && owner.within_limits()
        && parameters
            .iter()
            .enumerate()
            .all(|(position, param)| param.owner == *owner && param.position == position)
}

mod references;
