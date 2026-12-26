//! Source edits justified by a retained semantic snapshot.

mod bindings;
mod missing;
#[cfg(test)]
mod tests;
pub mod trait_members;

use self::trait_members::TraitFixes;
use crate::{
    AnalyzerQueries,
    ide::{
        annotations,
        imports::{self, ImportQuery, SourceEdit, leaf::Bindings},
        references::BindingRenames,
    },
};
use kagari_base::{
    cancellation::CancellationToken, identifier::is_identifier, identity::definition::DefinitionId,
    span::Span,
};
use kagari_lint::registry::LintId;
use kagari_sema::{
    analysis::error::AnalysisError,
    db::{ModuleView, ProjectView},
};
use kagari_source::{
    diagnostic::{Diagnostic, DiagnosticKind},
    identity::{FileId, FileSpan},
    source::SourceFile,
};
use kagari_syntax::{
    ast::visit::{ElementRef, NodeRef},
    token::TokenKind,
};
use kagari_types::names::NameNamespace;
use std::collections::{HashMap, hash_map::Entry};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditTarget {
    Declaration(DefinitionId, FileSpan),
    Import {
        origin: FileSpan,
        bindings: Option<Bindings>,
    },
}

/// A titled edit plan in the captured physical document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditPlan {
    pub title: String,
    pub edits: Vec<SourceEdit>,
    pub target: Option<EditTarget>,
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
    search: imports::Search<'_>,
    cancel: &CancellationToken,
) -> Result<Vec<EditPlan>, AnalysisError> {
    let Some(span) = diagnostic.span else {
        return Ok(Vec::new());
    };
    match &diagnostic.kind {
        DiagnosticKind::InvalidStructInitializer { .. } => {
            Ok(missing::entries(view, source, span, None, cancel)?
                .into_iter()
                .collect())
        }
        DiagnosticKind::NonExhaustiveEnumMatch {
            uncovered_variants, ..
        } => Ok(
            missing::entries(view, source, span, Some(uncovered_variants), cancel)?
                .into_iter()
                .collect(),
        ),
        DiagnosticKind::UnknownName { name } => import_fixes(
            view,
            source,
            span,
            name,
            NameNamespace::Value,
            search,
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
            search,
            cancel,
        ),
        DiagnosticKind::InvalidAssignmentTarget { .. } => {
            Ok(bindings::allow_assignment(view, source, span, cancel)?
                .into_iter()
                .collect())
        }
        _ => {
            let mut members = TraitFixes::default();
            members.record(diagnostic);
            Ok(members
                .plans(view, source, cancel)?
                .into_iter()
                .map(|(_, plan)| plan)
                .collect())
        }
    }
}

fn import_fixes(
    view: &ProjectView,
    source: &SourceFile,
    span: Span,
    name: &str,
    namespace: NameNamespace,
    search: imports::Search<'_>,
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
    Ok(imports::suggestions(view, source, query, search, cancel)?
        .into_iter()
        .map(|candidate| {
            let target = Some(EditTarget::Import {
                origin: candidate.origin,
                bindings: candidate.bindings,
            });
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

/// Plans for one physical document and one of its owning project views.
/// Reuse each selected module's binding sites only until this request ends.
pub struct LintFixes<'a> {
    view: &'a ProjectView,
    source: &'a SourceFile,
    renames: HashMap<FileId, BindingRenames<'a>>,
}

impl<'a> LintFixes<'a> {
    pub fn new(view: &'a ProjectView, source: &'a SourceFile) -> Self {
        Self {
            view,
            source,
            renames: HashMap::new(),
        }
    }

    /// Requires a lint verified at this range in the same snapshot.
    pub fn plans(
        &mut self,
        span: Span,
        lint: LintId,
        cancel: &CancellationToken,
    ) -> Result<Vec<EditPlan>, AnalysisError> {
        let source = self.source;
        let Some(module) = self.view.queries().analysis_at(source.id(), span.start) else {
            return Ok(Vec::new());
        };
        let mut plans = Vec::new();
        match lint {
            LintId::UnusedBinding | LintId::UnusedParameter => {
                let locals = match self.renames.entry(module.source().id()) {
                    Entry::Occupied(entry) => entry.into_mut(),
                    Entry::Vacant(entry) => entry.insert(BindingRenames::for_module(
                        self.view, module, source, cancel,
                    )?),
                };
                plans.extend(bindings::unused(locals, source, span, cancel)?);
                plans.extend(unused_suppression(
                    module,
                    source,
                    span,
                    lint.rule().name,
                    cancel,
                )?);
            }
            LintId::UnnecessaryVar => {
                plans.extend(bindings::keyword(
                    module,
                    source,
                    span,
                    TokenKind::VarKw,
                    cancel,
                )?);
            }
            _ => {}
        }
        Ok(plans)
    }
}

fn unused_suppression(
    module: ModuleView<'_>,
    source: &SourceFile,
    span: Span,
    rule: &str,
    cancel: &CancellationToken,
) -> Result<Option<EditPlan>, AnalysisError> {
    let syntax = module.syntax();
    let mut owner = None;
    syntax.visit_owned(&mut |node| {
        let body = node.body_span();
        if cancel.check().is_err() || body.start > span.start || body.end < span.end {
            return false;
        }
        if matches!(
            node,
            NodeRef::FnDef(_) | NodeRef::MethodDef(_) | NodeRef::StaticDef(_)
        ) {
            owner = Some(node);
        }
        true
    });
    cancel.check()?;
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
