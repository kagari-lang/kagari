//! Retained body facts and shared signature contracts, with no checking workspace.

use crate::{
    db::semantic_cache::Fingerprint,
    semantic::signatures::BodySignatures,
    typeck::{
        scalar::ScalarValue,
        table::{BodyCheckResult, TypeTable},
    },
};
use kagari_hir::{
    collections::HashMap,
    hir::ids::{BodyOwner, ConstId},
};
use kagari_types::ty::Ty;
use std::sync::Arc;

/// Signature and body facts produced by type checking, alongside external diagnostics.
///
/// Error types can remain in a recovered result; [`crate::AnalysisResult`] owns diagnostics and
/// the checked conversion gate. The table is not embedded into each HIR node.
///
/// For `fn add(x: i32) -> i32 { x + 1 }`, [`Self::signatures`] describes `x` and
/// the return type. [`Self::type_table`] records the parameter reference and sum's
/// types and selected addition operation. All local IDs refer to the lowering
/// retained by the enclosing analysis; copying facts does not rebase those IDs.
/// Selected-body queries may leave unrelated bodies unchecked. Their enclosing
/// analysis exposes completion evidence separately from this read-only table.
#[derive(Debug, Clone)]
pub struct ModuleFacts {
    /// Structural identities of lexical roots already computed while checking.
    pub(crate) body_hashes: Arc<HashMap<BodyOwner, Option<Fingerprint>>>,
    /// Shared callable/static contracts normalized in this body environment.
    pub(crate) signatures: Arc<BodySignatures>,
    /// Local constant IDs to inferred/declared semantic types.
    pub(crate) consts: HashMap<ConstId, Ty>,
    /// Successfully evaluated scalar constants; absent entries have no published scalar value.
    pub(crate) const_values: HashMap<ConstId, ScalarValue>,
    /// Node-keyed types and selected call/member/protocol facts.
    pub(crate) type_table: TypeTable,
}

impl ModuleFacts {
    /// Returns the facts for a checked owner in this module's current lowering.
    pub fn body(&self, owner: BodyOwner) -> Option<&BodyCheckResult> {
        self.type_table.body(owner)
    }

    pub(crate) fn body_is_valid(&self, owner: BodyOwner) -> bool {
        self.body(owner).is_some_and(BodyCheckResult::is_valid)
    }

    /// Borrows normalized callable/static contracts from the fixed body environment.
    pub fn signatures(&self) -> &BodySignatures {
        &self.signatures
    }

    /// Borrows node-keyed facts from this result's matching lowered module.
    ///
    /// Missing entries can mean an inapplicable operation, an unchecked body, or
    /// recovery after an error. This table alone cannot prove executable validity.
    pub fn type_table(&self) -> &TypeTable {
        &self.type_table
    }

    /// Borrows inferred or declared types of this module's scalar constants.
    pub fn consts(&self) -> &HashMap<ConstId, Ty> {
        &self.consts
    }

    /// Borrows successfully evaluated scalar constants without evaluating source.
    pub fn const_values(&self) -> &HashMap<ConstId, ScalarValue> {
        &self.const_values
    }
}
