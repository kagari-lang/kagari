//! Fixed caller assumptions used by all inference and checked passes of a body.

use crate::{
    aggregates::CatalogView, declarations::Declarations, resolver::resolved::ResolvedName,
    semantic::signatures::TypedFunction, typeck::GenericBounds,
};
use kagari_hir::hir::ids::TraitId;
use kagari_types::ty::{NominalTy, Ty};

pub(super) fn function_bounds(
    owner: Option<TraitId>,
    function: &TypedFunction,
    declarations: &Declarations,
    catalog: &CatalogView<'_>,
) -> GenericBounds {
    let mut bounds = function.bounds.clone();
    if let Some(contract) = owner
        .and_then(|id| declarations.definition(ResolvedName::Trait(id)))
        .and_then(|id| catalog.trait_(id))
    {
        let receiver = Ty::self_type(contract.id.clone());
        let applied = NominalTy {
            declaration: contract.id.clone(),
            arguments: contract
                .generic_params
                .iter()
                .map(|param| param.as_type())
                .collect(),
            associated_types: Default::default(),
        };
        bounds.entry(receiver).or_default().push(applied);
    }
    bounds
}
