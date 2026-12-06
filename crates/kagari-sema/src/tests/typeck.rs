use crate::{
    resolver::resolve_names,
    tests::{common, common::check_module},
};
use kagari_hir::hir::{expr::ExprKind, pattern::PatternKind, stmt::StmtKind};
use kagari_source::{diagnostic::DiagnosticKind, source::SourceFile};

use kagari_types::scalar::BuiltinType;

mod native_fields;
mod recovery;
mod standard;
mod traits;
mod typed_facts;
