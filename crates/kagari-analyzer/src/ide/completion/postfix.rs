//! Postfix keywords keep the receiver and replace only the name after the dot.

use super::{
    CompletionCandidate, CompletionKind,
    context::{CompletionSite, ValueUse},
};
use crate::file::FileQueries;
use kagari_hir::hir::{ids::BodyOwner, item::function::FunctionKind};
use kagari_syntax::ast::visit::NodeRef;
use kagari_types::ty::{Ty, TyKind};

pub(super) fn await_candidate(
    site: &CompletionSite<'_>,
    file: &FileQueries<'_>,
    receiver: &Ty,
) -> Option<CompletionCandidate> {
    let declarations = file.facts().declarations;
    let output = declarations.await_output(receiver)?;
    let accepts = match site.value_use() {
        ValueUse::Operand => true,
        ValueUse::Callee => matches!(output.kind(), TyKind::Function { .. }),
        ValueUse::Place | ValueUse::Qualifier => false,
    };
    if !accepts || !async_context(site, file) {
        return None;
    }
    let mut item = CompletionCandidate::plain("await", CompletionKind::Keyword);
    if !output.is_unresolved() {
        item.ty = Some(output.clone());
        item.detail = Some(declarations.display_type(output));
    }
    Some(item)
}

fn async_context(site: &CompletionSite<'_>, file: &FileQueries<'_>) -> bool {
    // Closures and async blocks share the selected named body's type table,
    // but each establishes its own suspension context.
    for node in site.enclosing.iter().rev() {
        match node {
            NodeRef::ClosureExpr(closure) => return closure.is_async(),
            NodeRef::AsyncBlockExpr(_) => return true,
            NodeRef::FnDef(_)
            | NodeRef::MethodDef(_)
            | NodeRef::StaticDef(_)
            | NodeRef::ConstDef(_) => break,
            _ => {}
        }
    }
    let Some(BodyOwner::Function(id)) = file.body_owner() else {
        return false;
    };
    let function = &file.module.items().functions[id.index()];
    function.is_async && !matches!(function.kind, FunctionKind::TraitMethod(_))
}
