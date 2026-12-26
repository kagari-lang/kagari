//! Fixed caller assumptions used by all inference and checked passes of a body.

use crate::{
    AnalyzedModule,
    aggregates::CatalogView,
    declarations::Declarations,
    resolver::resolved::ResolvedName,
    semantic::signatures::TypedFunction,
    typeck::{GenericBounds, check::function_type_context, constraints},
};
use kagari_hir::hir::{
    ids::{BodyOwner, TraitId},
    item::storage::ConstOwner,
};
use kagari_types::ty::{NominalTy, Ty};

impl AnalyzedModule {
    /// Recover the declared assumptions used to check this body, before expansion.
    pub(in crate::typeck) fn declared_body_bounds(
        &self,
        owner: BodyOwner,
        catalog: &CatalogView<'_>,
    ) -> Option<GenericBounds> {
        let module = &self.lowered.module;
        if let BodyOwner::Function(id) = owner {
            let context =
                function_type_context(&module.headers.functions[id.index()], &self.declarations);
            return Some(function_bounds(
                context.self_type,
                self.typed.signatures().function(id)?,
                &self.declarations,
                catalog,
            ));
        }
        if let BodyOwner::Const(id) = owner
            && let Some(ConstOwner::Impl(id)) = module.constant(id).owner
            && let header = &module.headers.impls[id.index()]
            && header.trait_ref.is_none()
        {
            return Some(constraints::implementation_bounds(
                module,
                header,
                &self.declarations,
                self.typed.type_table().signature_facts(),
            ));
        }
        Some(GenericBounds::default())
    }
}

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
