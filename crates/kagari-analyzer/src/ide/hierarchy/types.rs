//! Direct type relations from visible checked aggregate contracts.

use super::{Hierarchy, HierarchyItem, HierarchyKind, ItemKey, TypeDirection, item};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_sema::{
    aggregates::{
        CatalogView,
        implementations::{ImplementationSearchError, ImplementationSignature},
        traits::TraitSignature,
    },
    analysis::error::AnalysisError,
    db::ProjectView,
};
use kagari_types::ty::{NominalTy, Ty, TyKind};
use std::collections::BTreeMap;

pub(super) fn relations(
    hierarchy: &Hierarchy<'_>,
    root: &HierarchyItem,
    direction: TypeDirection,
    cancel: &CancellationToken,
) -> Result<Vec<HierarchyItem>, AnalysisError> {
    let mut results = BTreeMap::new();
    for view in hierarchy.views {
        cancel.check()?;
        if item(view, &root.definition, HierarchyKind::Type, cancel)?.as_ref() != Some(root) {
            continue;
        }
        let catalog = view.aggregates(cancel)?.scope(cancel)?;
        let mut query = Neighbors {
            view,
            cancel,
            results: &mut results,
        };
        match direction {
            TypeDirection::Super => query.parents(&catalog, &root.definition)?,
            TypeDirection::Sub => query.children(&catalog, &root.definition)?,
        }
    }
    Ok(results.into_values().collect())
}

struct Neighbors<'a> {
    view: &'a ProjectView,
    cancel: &'a CancellationToken,
    results: &'a mut BTreeMap<ItemKey, HierarchyItem>,
}

impl Neighbors<'_> {
    fn add(&mut self, id: &DefinitionId) -> Result<(), AnalysisError> {
        if let Some(item) = item(self.view, id, HierarchyKind::Type, self.cancel)? {
            self.results.insert(item.key(), item);
        }
        Ok(())
    }

    fn parents(
        &mut self,
        catalog: &CatalogView<'_>,
        id: &DefinitionId,
    ) -> Result<(), AnalysisError> {
        if id.kind() == Some(DefinitionKind::Trait) {
            if let Some(contract) = catalog.trait_(id)
                && usable_trait(catalog, contract, self.cancel)?
            {
                for parent in &contract.supertraits {
                    self.cancel.check()?;
                    self.add(&parent.declaration)?;
                }
            }
            return Ok(());
        }
        for implementation in catalog.implementations() {
            self.cancel.check()?;
            let trait_id = &implementation.trait_type.declaration;
            if receiver(implementation) == Some(id)
                && self.authored(implementation)
                && let Some(contract) = catalog.trait_(trait_id)
                && usable_trait(catalog, contract, self.cancel)?
            {
                self.add(trait_id)?;
            }
        }
        Ok(())
    }

    fn children(
        &mut self,
        catalog: &CatalogView<'_>,
        id: &DefinitionId,
    ) -> Result<(), AnalysisError> {
        let Some(target) = catalog.trait_(id) else {
            return Ok(());
        };
        if !usable_trait(catalog, target, self.cancel)? {
            return Ok(());
        }
        // Import and type aliases can hide a trait's spelling. The checked
        // catalog owns these edges and its trait bucket needs no textual gate.
        for contract in catalog.traits() {
            self.cancel.check()?;
            if contract
                .supertraits
                .iter()
                .any(|parent| &parent.declaration == id)
                && usable_trait(catalog, contract, self.cancel)?
            {
                self.add(&contract.id)?;
            }
        }
        for implementation in catalog.declared_trait_implementations(id, self.cancel) {
            let implementation = implementation?;
            if let Some(receiver) = receiver(implementation)
                && self.authored(implementation)
            {
                self.add(receiver)?;
            }
        }
        Ok(())
    }

    fn authored(&self, implementation: &ImplementationSignature) -> bool {
        self.view
            .module_by_identity(implementation.id.module())
            .is_some_and(|module| module.implementation_location(&implementation.id).is_some())
    }
}

fn receiver(implementation: &ImplementationSignature) -> Option<&DefinitionId> {
    match implementation.for_type.kind() {
        TyKind::Host(ty)
        | TyKind::Struct(ty)
        | TyKind::ValueStruct(ty)
        | TyKind::Enum(ty)
        | TyKind::NativeObject(ty) => Some(&ty.declaration),

        _ => None,
    }
}

/// Use the same bounded inheritance walk that checks semantic trait expansion.
/// Symbolic arguments preserve the declaration shape without inventing an instantiation.
fn usable_trait(
    catalog: &CatalogView<'_>,
    contract: &TraitSignature,
    cancel: &CancellationToken,
) -> Result<bool, AnalysisError> {
    let applied = NominalTy {
        declaration: contract.id.clone(),
        arguments: contract
            .generic_params
            .iter()
            .map(|parameter| Ty::parameter(parameter.identity()))
            .collect(),
        associated_types: BTreeMap::new(),
    };
    match catalog.trait_closure(&applied, &Ty::self_type(contract.id.clone()), cancel) {
        Ok(_) => Ok(true),
        Err(ImplementationSearchError::LimitExceeded) => Ok(false),
        Err(ImplementationSearchError::Cancelled) => Err(AnalysisError::Cancelled),
    }
}
