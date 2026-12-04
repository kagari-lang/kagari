//! Dynamic views retain explicit outputs and erase a bounded iterator output.

use crate::{
    aggregates::{
        AggregateCatalog,
        implementations::{ImplementationSearchContext, ImplementationSearchError},
    },
    types::{NominalType, TypeId, TypeSubstitution},
};
use kagari_common::cancellation::CancellationToken;
use kagari_types::{
    language::Protocol,
    ty::substitution::{MAX_TYPE_DEPTH, MAX_TYPE_NODES},
};

impl AggregateCatalog {
    /// `Self` carries its owner's formal application, not arbitrary arguments or
    /// outputs of that trait. Projection receivers inherit the member's declared bounds.
    pub(super) fn receiver_bound_holds(
        &self,

        actual: &TypeId,
        required: &NominalType,
        search: ImplementationSearchContext<'_>,
    ) -> Result<bool, ImplementationSearchError> {
        let available = match actual {
            TypeId::SelfType(owner) if let Some(contract) = self.trait_(owner) => {
                let own = NominalType {
                    declaration: owner.clone(),
                    arguments: contract
                        .generic_params
                        .iter()
                        .cloned()
                        .map(TypeId::Generic)
                        .collect(),
                    associated_types: Default::default(),
                };
                self.trait_closure(&own, actual, search.cancel)?
            }
            TypeId::Projection { .. } => {
                self.declared_interfaces(actual, search.assumptions, search.cancel)?
            }
            _ => return Ok(false),
        };
        Ok(available
            .iter()
            .any(|bound| bound.satisfies_for(required, actual)))
    }

    /// Canonicalizes value arguments within a requirement or implementation header.
    /// The application's own associated constraints are preserved exactly.
    pub fn canonical_interface_application(&self, interface: &NominalType) -> NominalType {
        let TypeId::Trait(interface) =
            TypeId::Trait(interface.clone()).map_children(|ty| self.canonical_value_type(ty))
        else {
            unreachable!("interface application")
        };
        interface
    }

    /// Canonicalizes executable value types. Unlike an implementation requirement,
    /// an Iterable value with an omitted Iter exposes the bounded iterator view.
    /// Explicit outputs remain exact, including inside nested value types.
    /// Associated projections remain unresolved; invalid interface ancestry or
    /// an exceeded type traversal limit produces an error type.
    pub fn canonical_value_type(&self, ty: &TypeId) -> TypeId {
        fn walk(
            catalog: &AggregateCatalog,

            ty: &TypeId,
            depth: usize,
            remaining: &mut usize,
        ) -> TypeId {
            if depth > MAX_TYPE_DEPTH || *remaining == 0 {
                return TypeId::Error;
            }
            *remaining -= 1;
            let ty = ty.map_children(|child| walk(catalog, child, depth + 1, remaining));
            if let TypeId::Trait(interface) = &ty {
                return catalog
                    .interface_closure(interface, &ty, &Default::default())
                    .ok()
                    .and_then(|interfaces| interfaces.into_iter().next())
                    .map(TypeId::Trait)
                    .unwrap_or(TypeId::Error);
            }
            ty
        }
        if !ty.contains_interface() {
            return ty.clone();
        }
        let mut remaining = MAX_TYPE_NODES;
        walk(self, ty, 0, &mut remaining)
    }

    /// An Iterable value hides its concrete iterator behind the declared
    /// Iterator bound. Concrete receivers and implementation proofs keep the
    /// original output; this closure describes only a dynamic value's surface.
    pub fn interface_closure(
        &self,

        interface: &NominalType,
        receiver: &TypeId,
        cancel: &CancellationToken,
    ) -> Result<Vec<NominalType>, ImplementationSearchError> {
        let mut closure = self.trait_closure(interface, receiver, cancel)?;
        for parent in &mut closure {
            cancel
                .check()
                .map_err(|_| ImplementationSearchError::Cancelled)?;
            if Some(parent.declaration.clone()) != self.protocol(Protocol::Iterable).cloned() {
                continue;
            }
            let Some(iter) = self.associated_member(&parent.declaration, "Iter").cloned() else {
                continue;
            };
            if parent.associated_types.contains_key(&iter) {
                continue;
            }
            let Some(contract) = self.trait_(&parent.declaration) else {
                continue;
            };
            let Some([bound]) = contract.associated_types.get(&iter).map(Vec::as_slice) else {
                continue;
            };
            if Some(bound.declaration.clone()) != self.protocol(Protocol::Iterator).cloned() {
                continue;
            }
            let substitution: TypeSubstitution = contract
                .generic_params
                .iter()
                .cloned()
                .zip(parent.arguments.iter().cloned())
                .collect();
            let erased = TypeId::Trait(bound.instantiate(&substitution))
                .with_associated_types(parent, &TypeId::SelfType(parent.declaration.clone()));
            if erased.contains_self_type() || erased.contains_projection() {
                continue;
            }
            parent.associated_types.insert(iter, erased);
        }
        Ok(closure)
    }
}
