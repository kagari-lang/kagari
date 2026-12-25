//! Source edits justified by a retained semantic snapshot.

#[cfg(test)]
mod tests;
mod trait_members;

use crate::{
    AnalyzerQueries,
    ide::{
        annotations,
        imports::{self, ImportQuery, SourceEdit},
    },
    lexical_index::LexicalIndex,
};
use kagari_base::{
    cancellation::CancellationToken, identifier::is_identifier, identity::definition::DefinitionId,
    span::Span,
};
use kagari_sema::{analysis::error::AnalysisError, db::ProjectView};
use kagari_source::{
    diagnostic::{Diagnostic, DiagnosticKind},
    identity::FileSpan,
    source::SourceFile,
};
use kagari_syntax::ast::visit::{ElementRef, NodeRef};
use kagari_types::names::NameNamespace;

/// A titled edit plan in the captured physical document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditPlan {
    pub title: String,
    pub edits: Vec<SourceEdit>,
    pub target: Option<(DefinitionId, FileSpan)>,
}

/// Add or remove an annotation only for a binding with independent inference.
pub fn annotation(
    view: &ProjectView,
    source: &SourceFile,
    selection: Span,
    cancel: &CancellationToken,
) -> Result<Option<EditPlan>, AnalysisError> {
    Ok(
        annotations::at(view, source, selection, cancel)?.map(|edit| EditPlan {
            title: if edit.text.is_empty() {
                "Remove type annotation"
            } else {
                "Add type annotation"
            }
            .into(),
            edits: vec![edit],
            target: None,
        }),
    )
}

/// Suggests edits supported by an exact Sema diagnostic and source range.
pub fn semantic_fixes(
    view: &ProjectView,
    source: &SourceFile,
    diagnostic: &Diagnostic,
    lexical: Option<&LexicalIndex>,
    cancel: &CancellationToken,
) -> Result<Vec<EditPlan>, AnalysisError> {
    let Some(span) = diagnostic.span else {
        return Ok(Vec::new());
    };
    match &diagnostic.kind {
        DiagnosticKind::UnknownName { name } => import_fixes(
            view,
            source,
            span,
            name,
            NameNamespace::Value,
            lexical,
            cancel,
        ),
        DiagnosticKind::UnknownType { type_name, .. }
        | DiagnosticKind::UnknownTypeAnnotation { type_name }
        | DiagnosticKind::UnknownConstType { type_name, .. } => import_fixes(
            view,
            source,
            span,
            type_name,
            NameNamespace::Type,
            lexical,
            cancel,
        ),
        DiagnosticKind::TraitMethodMismatch { .. }
        | DiagnosticKind::InvalidAssociatedType { .. } => {
            Ok(trait_members::missing(view, source, span, cancel)?
                .into_iter()
                .collect())
        }
        _ => Ok(Vec::new()),
    }
}

fn import_fixes(
    view: &ProjectView,
    source: &SourceFile,
    span: Span,
    name: &str,
    namespace: NameNamespace,
    lexical: Option<&LexicalIndex>,
    cancel: &CancellationToken,
) -> Result<Vec<EditPlan>, AnalysisError> {
    if !is_identifier(name) || source.text().get(span.start..span.end) != Some(name) {
        return Ok(Vec::new());
    }
    let query = ImportQuery {
        span,
        spelling: name,
        namespace,
        exact: true,
    };
    Ok(imports::suggestions(view, source, query, lexical, cancel)?
        .into_iter()
        .map(|candidate| {
            let target = Some((candidate.target, candidate.origin));
            match candidate.import {
                Some(edit) => EditPlan {
                    title: format!("Import {}", candidate.path),
                    edits: vec![edit],
                    target,
                },
                None => EditPlan {
                    title: format!("Use {}", candidate.path),
                    edits: vec![SourceEdit {
                        span,
                        text: candidate.replacement,
                    }],
                    target,
                },
            }
        })
        .collect())
}

/// Returns an authored-scope suppression for a verified unused-binding or parameter lint.
pub fn unused_suppression(
    view: &ProjectView,
    source: &SourceFile,
    span: Span,
    rule: &str,
    cancel: &CancellationToken,
) -> Result<Option<EditPlan>, AnalysisError> {
    if !matches!(rule, "unused_binding" | "unused_parameter") {
        return Ok(None);
    }
    let Some(module) = view.queries().analysis_at(source.id(), span.start) else {
        return Ok(None);
    };
    let syntax = module.syntax();
    let mut owner = None;
    for node in NodeRef::ModuleBody(syntax.body()).descendants() {
        cancel.check()?;
        let body = node.body_span();
        if matches!(
            node,
            NodeRef::FnDef(_) | NodeRef::MethodDef(_) | NodeRef::StaticDef(_)
        ) && body.start <= span.start
            && body.end >= span.end
        {
            owner = Some(node);
        }
    }
    let Some(owner) = owner else { return Ok(None) };
    let name = owner
        .declaration_name()
        .and_then(|name| name.text())
        .unwrap_or_default();
    let insertion = format!("#[tool::allow(\"{rule}\")]");
    let after_attributes = owner
        .attributes()
        .last()
        .map_or(owner.body_span().start, |attribute| {
            attribute.body_span().end
        });
    let at = owner
        .elements()
        .into_iter()
        .find_map(|element| match element {
            ElementRef::Token(token)
                if token.span().start >= after_attributes && !token.lexical_kind().is_trivia() =>
            {
                Some(token.span().start)
            }
            _ => None,
        })
        .unwrap_or(after_attributes);
    Ok(Some(EditPlan {
        title: format!("Allow {rule} in {name}"),
        target: None,
        edits: vec![imports::before_item(source.text(), at, &insertion)],
    }))
}
