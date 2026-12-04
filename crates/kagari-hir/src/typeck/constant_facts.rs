//! Checked constant prerequisites reused by imports and function-body analysis.

use crate::{
    DiagnosticBuffer,
    collections::HashMap,
    hir::ids::ConstId,
    typeck::{scalar::ScalarValue, table::TypeTable},
    types::TypeId,
};

/// Facts for one exact source lowering, before checking statics or function bodies.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CheckedConstants {
    pub types: HashMap<ConstId, TypeId>,
    pub values: HashMap<ConstId, ScalarValue>,
    pub table: TypeTable,
    pub diagnostics: DiagnosticBuffer,
}
