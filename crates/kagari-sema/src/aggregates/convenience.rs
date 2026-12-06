//! One-shot queries for consumers that do not already hold a scoped catalog.

use crate::{
    aggregates::{
        AggregateCatalog, EnumSignature, FieldSignature, InherentMethodSignature,
        NativeTypeSignature, StructSignature, VariantSignature,
        implementations::{
            ImplementationSearchContext, ImplementationSearchError, ImplementationSignature,
        },
        indexed_items,
        traits::{MethodSignature, TraitSignature},
    },
    declarations::Declaration,
};
use kagari_base::identity::definition::DefinitionId;
use kagari_types::ty::{NominalTy, Ty};

impl AggregateCatalog {
    /// One-shot form of [`CatalogView::native_type`](super::CatalogView::native_type).
    pub fn native_type(&self, id: &DefinitionId) -> Option<&NativeTypeSignature> {
        self.scope_uncancelled().native_type(id)
    }

    /// One-shot form of [`CatalogView::structure`](super::CatalogView::structure).
    pub fn structure(&self, id: &DefinitionId) -> Option<&StructSignature> {
        self.scope_uncancelled().structure(id)
    }

    /// Visits visible structs in definition-key order, retaining one scoped filter.
    pub fn structures(&self) -> impl Iterator<Item = &StructSignature> {
        indexed_items(self.scope_uncancelled().into_visible_modules(), |module| {
            &module.structures
        })
    }

    /// One-shot form of [`CatalogView::enumeration`](super::CatalogView::enumeration).
    pub fn enumeration(&self, id: &DefinitionId) -> Option<&EnumSignature> {
        self.scope_uncancelled().enumeration(id)
    }

    /// Visits visible enums in definition-key order, retaining one scoped filter.
    pub fn enumerations(&self) -> impl Iterator<Item = &EnumSignature> {
        indexed_items(self.scope_uncancelled().into_visible_modules(), |module| {
            &module.enumerations
        })
    }

    /// One-shot form of [`CatalogView::field`](super::CatalogView::field).
    pub fn field(&self, id: &DefinitionId) -> Option<&FieldSignature> {
        self.scope_uncancelled().field(id)
    }

    /// One-shot form of [`CatalogView::variant`](super::CatalogView::variant).
    pub fn variant(&self, id: &DefinitionId) -> Option<&VariantSignature> {
        self.scope_uncancelled().variant(id)
    }

    /// One-shot form of [`CatalogView::inherent_const_site`](super::CatalogView::inherent_const_site).
    pub fn inherent_const_site(&self, id: DefinitionId) -> Option<&Declaration> {
        self.scope_uncancelled().inherent_const_site(id)
    }

    /// One-shot form of [`CatalogView::inherent_method_by_id`](super::CatalogView::inherent_method_by_id).
    pub fn inherent_method_by_id(&self, id: &DefinitionId) -> Option<&InherentMethodSignature> {
        self.scope_uncancelled().inherent_method_by_id(id)
    }

    /// Visits visible traits in definition-key order, retaining one scoped filter.
    pub fn traits(&self) -> impl Iterator<Item = &TraitSignature> {
        indexed_items(self.scope_uncancelled().into_visible_modules(), |module| {
            &module.traits
        })
    }

    /// One-shot form of [`CatalogView::trait_`](super::CatalogView::trait_).
    pub fn trait_(&self, id: &DefinitionId) -> Option<&TraitSignature> {
        self.scope_uncancelled().trait_(id)
    }

    /// One-shot form of [`CatalogView::trait_method`](super::CatalogView::trait_method).
    pub fn trait_method(&self, id: &DefinitionId) -> Option<&MethodSignature> {
        self.scope_uncancelled().trait_method(id)
    }

    /// Visits visible implementations in definition-key order, retaining one scoped filter.
    pub fn implementations(&self) -> impl Iterator<Item = &ImplementationSignature> {
        let scoped = self.scope_uncancelled();
        scoped.indexes.candidates.implementations(scoped.filter)
    }

    /// One-shot form of [`CatalogView::implementation_signature`](super::CatalogView::implementation_signature).
    pub fn implementation_signature(&self, id: &DefinitionId) -> Option<&ImplementationSignature> {
        self.scope_uncancelled().implementation_signature(id)
    }

    /// One-shot form of [`CatalogView::default_method`](super::CatalogView::default_method).
    pub fn default_method(
        &self,
        target: &DefinitionId,
    ) -> Option<(&ImplementationSignature, &MethodSignature)> {
        self.scope_uncancelled().default_method(target)
    }

    /// One-shot form of [`CatalogView::implementation_method`](super::CatalogView::implementation_method).
    pub fn implementation_method(
        &self,
        method: &DefinitionId,
        trait_type: &NominalTy,
        receiver: &Ty,
        context: ImplementationSearchContext<'_>,
    ) -> Result<Option<(DefinitionId, Vec<Ty>)>, ImplementationSearchError> {
        self.scope(context.cancel)
            .map_err(|_| ImplementationSearchError::Cancelled)?
            .implementation_method(method, trait_type, receiver, context)
    }

    /// One-shot form of [`CatalogView::implementation_count_bounded`](super::CatalogView::implementation_count_bounded).
    pub fn implementation_count_bounded(
        &self,
        trait_type: &NominalTy,
        receiver: &Ty,
        context: ImplementationSearchContext<'_>,
    ) -> Result<usize, ImplementationSearchError> {
        self.scope(context.cancel)
            .map_err(|_| ImplementationSearchError::Cancelled)?
            .implementation_count_bounded(trait_type, receiver, context)
    }
}
