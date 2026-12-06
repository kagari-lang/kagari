//! Borrowed semantic inputs, separate from caller-owned selection and checking state.

use crate::{
    aggregates::{
        AggregateCatalog, EnumSignature, InherentConstSignature, InherentMethodSignature,
        StructSignature, implementations::ImplementationSignature, traits::TraitSignature,
    },
    declarations::Declarations,
    resolver::resolved::ResolvedName,
    semantic::signatures::{BodySignatures, TypedFunction},
    typeck::scalar::ScalarValue,
    typed_imports::{constants::ImportedConstants, functions::ImportedFunctions},
};
use kagari_base::identity::definition::DefinitionId;
use kagari_hir::{collections::HashMap, hir::ids::ConstId};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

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
    ) -> impl Iterator<Item = (&'a InherentMethodSignature, bool)>;

    fn inherent_consts(
        self,
        receiver: &Ty,
    ) -> impl Iterator<Item = (&'a DefinitionId, &'a InherentConstSignature, bool)>;
}

#[derive(Clone, Copy)]
pub(super) struct BorrowedSema<'a> {
    pub(super) aggregates: &'a AggregateCatalog,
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

    /// Only reject provably different primitive heads. Generics and projections can
    /// acquire a new head during matching, which remains the caller's responsibility.
    fn inherent_methods(
        self,
        receiver: &Ty,
    ) -> impl Iterator<Item = (&'a InherentMethodSignature, bool)> {
        let primitive = primitive_head(receiver);
        self.aggregates.inherent_methods().map(move |method| {
            let may_match = primitive
                .zip(primitive_head(&method.owner))
                .is_none_or(|(a, b)| a == b);
            (method, may_match)
        })
    }

    /// Includes hidden candidates so the checker can distinguish missing from inaccessible.
    /// No visibility or bound proof is inferred from occurrence in this iterator.
    fn inherent_consts(
        self,
        receiver: &Ty,
    ) -> impl Iterator<Item = (&'a DefinitionId, &'a InherentConstSignature, bool)> {
        let primitive = primitive_head(receiver);
        self.aggregates.inherent_consts().map(move |(id, item)| {
            let may_match = primitive
                .zip(primitive_head(&item.owner))
                .is_none_or(|(a, b)| a == b);
            (id, item, may_match)
        })
    }
}

/// Borrow the reachable contracts for one trait, in existing catalog order.
pub(crate) fn trait_impls<'a>(
    catalog: &'a AggregateCatalog,
    id: &'a DefinitionId,
) -> impl Iterator<Item = &'a ImplementationSignature> {
    catalog
        .implementations()
        .filter(move |implementation| &implementation.trait_type.declaration == id)
}

fn primitive_head(ty: &Ty) -> Option<BuiltinType> {
    match ty.kind() {
        TyKind::Builtin(kind) => Some(*kind),
        _ => None,
    }
}
