//! Checked constant prerequisites reused by imports and function-body analysis.

use crate::{
    DiagnosticBuffer,
    typeck::{scalar::ScalarValue, table::TypeTable},
};
use kagari_hir::{collections::HashMap, hir::ids::ConstId};
use kagari_types::ty::Ty;

/// Facts for one exact source lowering, before checking statics or function bodies.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CheckedConstants {
    pub types: HashMap<ConstId, Ty>,
    pub values: HashMap<ConstId, ScalarValue>,
    pub table: TypeTable,
    pub diagnostics: DiagnosticBuffer,
}
