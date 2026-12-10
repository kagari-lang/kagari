//! Fixed caller assumptions used by all inference and checked passes of a body.

use crate::{
    aggregates::CatalogView, declarations::Declarations, resolver::resolved::ResolvedName,
    semantic::signatures::TypedFunction, typeck::trait_solver::BoundScope,
};
use kagari_base::cancellation::CancellationToken;
use kagari_hir::hir::item::Module;
use kagari_types::ty::{NominalTy, Ty};

pub(super) fn function_bounds(
    module: &Module,
    function: &TypedFunction,
    declarations: &Declarations,
    catalog: &CatalogView<'_>,
    cancel: &CancellationToken,
) -> BoundScope {
    let mut bounds = catalog
        .expanded_bounds(&function.bounds, cancel)
        .unwrap_or_else(|_| function.bounds.clone());
    if let Some(contract) = module
        .headers
        .traits
        .iter()
        .find(|item| {
            item.methods
                .iter()
                .any(|method| method.function == function.id)
        })
        .and_then(|item| declarations.definition(ResolvedName::Trait(item.id)))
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
        if let Ok(parents) = catalog.trait_closure(&applied, &receiver, cancel) {
            bounds.entry(receiver).or_default().extend(parents);
        }
    }
    BoundScope::prepare(bounds)
}
