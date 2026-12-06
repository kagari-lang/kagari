//! Dynamic views retain explicit outputs and erase a bounded iterator output.

use crate::{
    aggregates::{
        AggregateCatalog,
        implementations::{ImplementationSearchContext, ImplementationSearchError},
    },
    types::{NominalTyExt, TyExt, TypeSubstitution},
};
use kagari_base::cancellation::CancellationToken;
use kagari_types::{
    language::Protocol,
    ty::{
        NominalTy, Ty, TyKind,
        substitution::{MAX_TYPE_DEPTH, MAX_TYPE_NODES},
    },
};

impl AggregateCatalog {
    /// `Self` carries its owner's formal application, not arbitrary arguments or
    /// outputs of that trait. Projection receivers inherit the member's declared bounds.
    pub(super) fn receiver_bound_holds(
        &self,

        actual: &Ty,
        required: &NominalTy,
        search: ImplementationSearchContext<'_>,
    ) -> Result<bool, ImplementationSearchError> {
        let available = match actual.kind() {
            TyKind::SelfType(owner) if let Some(contract) = self.trait_(owner) => {
                let own = NominalTy {
                    declaration: owner.clone(),
                    arguments: contract
                        .generic_params
                        .iter()
                        .map(|param| param.as_type())
                        .collect(),
                    associated_types: Default::default(),
                };
                self.trait_closure(&own, actual, search.cancel)?
            }
            TyKind::Projection { .. } => {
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
    pub fn canonical_interface_application(&self, interface: &NominalTy) -> NominalTy {
        let TyKind::Trait(interface) = Ty::interface(interface.clone())
            .map_children(|ty| self.canonical_value_type(ty))
            .into_kind()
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
    pub fn canonical_value_type(&self, ty: &Ty) -> Ty {
        fn walk(catalog: &AggregateCatalog, ty: &Ty, depth: usize, remaining: &mut usize) -> Ty {
            if depth > MAX_TYPE_DEPTH || *remaining == 0 {
                return Ty::error();
            }
            *remaining -= 1;
            let ty = ty.map_children(|child| walk(catalog, child, depth + 1, remaining));
            if let TyKind::Trait(interface) = ty.kind() {
                return catalog
                    .interface_closure(interface, &ty, &Default::default())
                    .ok()
                    .and_then(|interfaces| interfaces.into_iter().next())
                    .map(Ty::interface)
                    .unwrap_or(Ty::error());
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

        interface: &NominalTy,
        receiver: &Ty,
        cancel: &CancellationToken,
    ) -> Result<Vec<NominalTy>, ImplementationSearchError> {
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
            let erased = Ty::interface(bound.substitute(&substitution))
                .with_associated_types(parent, &Ty::self_type(parent.declaration.clone()));
            if erased.contains_self_type() || erased.contains_projection() {
                continue;
            }
            parent.associated_types.insert(iter, erased);
        }
        Ok(closure)
    }
}
