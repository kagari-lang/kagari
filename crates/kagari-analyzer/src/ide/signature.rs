//! Signature help for an active call in a retained source revision.

mod semantic;
mod syntax;
#[cfg(test)]
mod tests;

use crate::{
    AnalyzerQueries,
    file::{FileQueries, SelectedBody},
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    span::Span,
};
use kagari_sema::{analysis::error::AnalysisError, db::ProjectView};
use kagari_source::identity::{FileId, FileSpan};
use kagari_syntax::ast::visit::NodeRef;
use kagari_types::ty::Ty;

/// A parameter's byte range within the rendered signature label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parameter {
    /// UTF-8 byte range, not source coordinates.
    pub label: Span,
    ty: Ty,
}

/// A checked callable and the syntactically active argument at the cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureInfo {
    /// Signature as shown to the editor, including the return type.
    pub label: String,
    /// Explicit parameters in call order, excluding an implicit method receiver.
    pub parameters: Vec<Parameter>,
    /// Zero-based argument slot; can exceed the parameter list in erroneous source.
    pub active_parameter: usize,
    /// Attached declaration documentation, without comment markers.
    pub documentation: Option<String>,
    /// Physical declaration site when the callable has one.
    pub declaration: Option<FileSpan>,
    result: Ty,
}

/// Returns signature help at a physical UTF-8 byte offset. The innermost active
/// call wins even when its closing delimiter or arguments have not been written.
/// An unresolved callee does not fall back to an enclosing call.
pub fn signature_help_at(
    view: &ProjectView,
    file: FileId,
    offset: usize,
    cancel: &CancellationToken,
) -> Result<Option<SignatureInfo>, AnalysisError> {
    cancel.check()?;
    let queries = view.queries();
    // A caret at a module's end can still belong to an unclosed call inside it.
    let Some(module) = queries.analysis_at(file, offset.saturating_sub(1)) else {
        return Ok(None);
    };
    let Some(call) = syntax::active_call(&module.syntax(), offset, cancel)? else {
        return Ok(None);
    };
    let Some(body) = SelectedBody::at(module, call.span.start, cancel)? else {
        return Ok(None);
    };
    let signature = semantic::signature(&queries, body.queries(cancel), call, cancel)?;
    cancel.check()?;
    Ok(signature)
}

/// Projects the active argument type without rendering signature help or
/// preparing the body a second time.
pub(crate) fn argument_type_at(
    file: &FileQueries<'_>,
    expression: NodeRef<'_>,
    offset: usize,
    cancel: &CancellationToken,
) -> Result<Option<Ty>, Cancelled> {
    let call = syntax::call_at(expression, offset, cancel);
    cancel.check()?;
    let Some((_, call)) = call else {
        return Ok(None);
    };
    Ok(semantic::with_contract(file, call, cancel, |contract| {
        contract.parameter_type(call.parameter)
    })?
    .flatten())
}
