//! Binder scope of a shared executable body, separate from its concrete owner.
use crate::types::ConcreteFunctionIdentity;
use crate::types::identity::last_segment;
use kagari_common::{cancellation::CancellationToken, identity::DefinitionKind};
use kagari_types::{
    declaration::verify::{native_bounds_valid, types_in_scope},
    ty::{GenericBound, GenericParam, Ty},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenericBody {
    pub parameters: Vec<GenericParam>,
    pub bounds: Vec<GenericBound>,
}

impl GenericBody {
    pub fn valid(&self, identity: &ConcreteFunctionIdentity, cancel: &CancellationToken) -> bool {
        !self.parameters.is_empty()
            && self
                .parameters
                .iter()
                .enumerate()
                .all(|(position, parameter)| {
                    (parameter.owner).contains(&identity.declaration)
                        && last_segment(&parameter.owner).is_some_and(|part| {
                            matches!(part.kind, DefinitionKind::Function | DefinitionKind::Method)
                        })
                        && parameter.position == position
                })
            && native_bounds_valid(&self.bounds, &self.parameters, cancel)
    }

    pub fn types_valid<'a>(
        &self,
        types: impl IntoIterator<Item = &'a Ty>,
        cancel: &CancellationToken,
    ) -> bool {
        types_in_scope(types, &self.parameters, cancel)
    }
}

mod references;
