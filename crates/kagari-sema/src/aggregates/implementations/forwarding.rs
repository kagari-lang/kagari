//! Adapt checked HIR headers to the shared library forwarding admission rule.

use super::ImplementationSignature;
use kagari_types::{
    language::conversion::library_forwarding_header_valid,
    ty::{GenericBound, GenericParam, NominalTy, Ty},
};

pub(super) fn canonical_header(implementation: &ImplementationSignature) -> bool {
    let unresolved = |interface: &NominalTy| {
        interface
            .arguments
            .iter()
            .chain(interface.associated_types.values())
            .any(Ty::is_unresolved)
    };
    if implementation.for_type.is_unresolved() || unresolved(&implementation.trait_type) {
        return false;
    }
    let mut bounds = Vec::new();
    for (target, constraints) in &implementation.bounds {
        if constraints.is_empty() {
            continue;
        }
        if target.is_unresolved() || constraints.iter().any(unresolved) {
            return false;
        }
        bounds.push(GenericBound {
            ty: (target).clone(),
            constraints: constraints.to_vec(),
        });
    }
    let parameters = implementation
        .generic_params
        .iter()
        .map(|p| GenericParam {
            owner: p.owner.clone(),
            position: p.position,
        })
        .collect::<Vec<_>>();
    library_forwarding_header_valid(
        &implementation.id,
        &parameters,
        &implementation.for_type,
        &implementation.trait_type,
        &bounds,
    )
}
