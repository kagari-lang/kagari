//! Fixed caller assumptions used by all inference and checked passes of a body.

use crate::{
    aggregates::{CatalogView, implementations::ImplementationSearchError},
    declarations::Declarations,
    resolver::resolved::ResolvedName,
    semantic::{body::ModuleFacts, signatures::TypedFunction},
    typeck::{GenericBounds, check::function_type_context, constraints},
};
use kagari_base::cancellation::CancellationToken;
use kagari_hir::{
    hir::{
        ids::{BodyOwner, TraitId},
        item::storage::ConstOwner,
    },
    lower::LoweredModule,
};
use kagari_types::ty::{NominalTy, Ty};

impl ModuleFacts {
    /// Expanded caller assumptions for a body in this lowering and its catalog.
    /// Returns `None` for a missing body or signature, not for an empty scope.
    ///
    /// # Errors
    /// Returns cancellation or a bounded inheritance expansion failure.
    pub fn body_assumptions(
        &self,
        lowered: &LoweredModule,
        declarations: &Declarations,
        owner: BodyOwner,
        catalog: &CatalogView<'_>,
        cancel: &CancellationToken,
    ) -> Result<Option<GenericBounds>, ImplementationSearchError> {
        cancel
            .check()
            .map_err(|_| ImplementationSearchError::Cancelled)?;
        self.declared_body_bounds(lowered, declarations, owner, catalog)
            .map(|bounds| catalog.expanded_bounds(&bounds, cancel))
            .transpose()
    }

    fn declared_body_bounds(
        &self,
        lowered: &LoweredModule,
        declarations: &Declarations,
        owner: BodyOwner,
        catalog: &CatalogView<'_>,
    ) -> Option<GenericBounds> {
        let module = &lowered.module;
        module.nodes.body_root(owner)?;
        if let BodyOwner::Function(id) = owner {
            let context =
                function_type_context(&module.headers.functions[id.index()], declarations);
            return Some(function_bounds(
                context.self_type,
                self.signatures().function(id)?,
                declarations,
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
                declarations,
                self.type_table().signature_facts(),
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
