//! Postfix keywords keep the receiver and replace only the name after the dot.

use super::{
    CompletionCandidate, CompletionKind,
    context::{CompletionSite, ValueUse},
};
use crate::{file::FileQueries, ide::cursor::async_context};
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
    if !accepts || !async_context(&site.enclosing, file) {
        return None;
    }
    let mut item = CompletionCandidate::plain("await", CompletionKind::Keyword);
    if !output.is_unresolved() {
        item.ty = Some(output.clone());
        item.detail = Some(declarations.display_type(output));
    }
    Some(item)
}
