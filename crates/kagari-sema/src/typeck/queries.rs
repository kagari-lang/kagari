//! Borrowed semantic inputs, separate from caller-owned selection and checking state.

use crate::{
    aggregates::{
        CatalogView, EnumSignature, InherentConstSignature, InherentMethodSignature,
        StructSignature, implementations::ImplementationSignature, traits::TraitSignature,
    },
    declarations::Declarations,
    resolver::resolved::ResolvedName,
    semantic::signatures::{BodySignatures, TypedFunction},
    typeck::scalar::ScalarValue,
    typed_imports::{constants::ImportedConstants, functions::ImportedFunctions},
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::definition::DefinitionId,
};
use kagari_hir::{collections::HashMap, hir::ids::ConstId};
use kagari_types::ty::Ty;

/// Read contracts from a prepared module view without searching or choosing an implementation.
/// The catalog already scopes reachability; callers own lexical imports, visibility checks,
/// substitution, bounds, search budgets and cancellation.
pub(super) trait SemaQueries<'a>: Copy {
    fn fn_signature(self, id: &DefinitionId) -> Option<&'a TypedFunction>;

    fn const_value(self, id: &DefinitionId) -> Option<&'a ScalarValue>;

    fn struct_signature(self, id: &DefinitionId) -> Option<&'a StructSignature>;

    fn enum_signature(self, id: &DefinitionId) -> Option<&'a EnumSignature>;

    fn trait_signature(self, id: &DefinitionId) -> Option<&'a TraitSignature>;

    fn inherent_methods(
        self,
        receiver: &Ty,
        cancel: &'a CancellationToken,
    ) -> impl Iterator<Item = Result<&'a InherentMethodSignature, Cancelled>>;

    fn inherent_consts(
        self,
        receiver: &Ty,
        cancel: &'a CancellationToken,
    ) -> impl Iterator<Item = Result<(&'a DefinitionId, &'a InherentConstSignature), Cancelled>>;
}

#[derive(Clone, Copy)]
pub(super) struct BorrowedSema<'a> {
    pub(super) aggregates: &'a CatalogView<'a>,
    pub(super) declarations: &'a Declarations,
    pub(super) signatures: &'a BodySignatures,
    pub(super) imported_functions: &'a ImportedFunctions,
    pub(super) imported_constants: &'a ImportedConstants,
    pub(super) const_values: Option<&'a HashMap<ConstId, ScalarValue>>,
}

impl<'a> SemaQueries<'a> for BorrowedSema<'a> {
    fn fn_signature(self, id: &DefinitionId) -> Option<&'a TypedFunction> {
        if let Some(ResolvedName::Function(slot)) = self.declarations.definition_target(id) {
            return self.signatures.function(slot);
        }
        self.imported_functions
            .target(id)
            .map(|item| &item.signature)
            .or_else(|| {
                self.aggregates
                    .inherent_method_by_id(id)
                    .map(|method| &method.function)
            })
    }

    fn const_value(self, id: &DefinitionId) -> Option<&'a ScalarValue> {
        if let Some(ResolvedName::Const(slot)) = self.declarations.definition_target(id) {
            return self.const_values?.get(&slot);
        }
        self.imported_constants.get(id).map(|item| &item.value)
    }

    fn struct_signature(self, id: &DefinitionId) -> Option<&'a StructSignature> {
        self.aggregates.structure(id)
    }

    fn enum_signature(self, id: &DefinitionId) -> Option<&'a EnumSignature> {
        self.aggregates.enumeration(id)
    }

    fn trait_signature(self, id: &DefinitionId) -> Option<&'a TraitSignature> {
        self.aggregates.trait_(id)
    }

    /// Receiver buckets preserve open/recovery heads; selection is still checked by the caller.
    fn inherent_methods(
        self,
        receiver: &Ty,
        cancel: &'a CancellationToken,
    ) -> impl Iterator<Item = Result<&'a InherentMethodSignature, Cancelled>> {
        self.aggregates.inherent_methods_for(receiver, cancel)
    }

    /// Includes hidden candidates so the checker can distinguish missing from inaccessible.
    /// No visibility or bound proof is inferred from occurrence in this iterator.
    fn inherent_consts(
        self,
        receiver: &Ty,
        cancel: &'a CancellationToken,
    ) -> impl Iterator<Item = Result<(&'a DefinitionId, &'a InherentConstSignature), Cancelled>>
    {
        self.aggregates.inherent_consts_for(receiver, cancel)
    }
}

/// Borrow raw receiver candidates for unbudgeted projection matching.
pub(crate) fn trait_impls<'a>(
    catalog: &'a CatalogView<'a>,
    id: &DefinitionId,
    receiver: &Ty,
) -> impl Iterator<Item = &'a ImplementationSignature> + use<'a> {
    catalog.trait_implementations(id, Some(receiver))
}
