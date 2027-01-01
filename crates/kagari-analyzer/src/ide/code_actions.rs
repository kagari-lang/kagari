//! Source edits justified by a retained semantic snapshot.

mod bindings;
#[cfg(test)]
mod extract_tests;
mod import_fixes;
#[cfg(test)]
mod inline_tests;
mod local;
#[cfg(test)]
mod local_tests;
#[cfg(test)]
mod match_arms_tests;
mod missing;
mod recheck;
mod rewrite;
#[cfg(test)]
mod rewrite_tests;
#[cfg(test)]
mod tests;
pub mod trait_members;

use self::{
    local::{Operation, evaluation::Edge},
    missing::Request,
    rewrite::Operation as Rewrite,
    trait_members::TraitFixes,
};
use crate::{
    AnalyzerQueries,
    file::SelectedBody,
    ide::{
        annotations,
        imports::{self, SourceEdit, leaf::Bindings},
        references::BindingRenames,
    },
};
use kagari_base::{
    cancellation::CancellationToken, identity::definition::DefinitionId, span::Span,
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
use kagari_types::ty::Ty;
use std::{
    collections::{HashMap, hash_map::Entry},
    ops::Range,
};

/// Physical selection, written operand and checked evaluation path. Body-local
/// slots are meaningful only during planning, never when comparing owners.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LocalEvidence {
    selection: local::Origin,
    expression: Range<usize>,
    anchor: Range<usize>,
    path: Vec<Edge>,
    binding: Option<(local::Origin, Range<usize>, Ty)>,
    semantics: local::Semantics,
}

/// Physical gesture and checked, lowering-independent facts for replay across owners.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RewriteEvidence {
    selection: local::Origin,
    site: Range<usize>,
    operation: rewrite::Evidence,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditTarget {
    Declaration(DefinitionId, FileSpan),
    Local(Box<LocalEvidence>),
    Rewrite(Box<RewriteEvidence>),
    Fields {
        constructor: (DefinitionId, FileSpan),
        applied: Option<Ty>,
        todo: Option<(DefinitionId, FileSpan)>,
    },
    /// The same arm text can refer to different applications or aliases.
    MatchArms {
        applied: Ty,
        enumeration: FileSpan,
        path: (DefinitionId, FileSpan),
        todo: (DefinitionId, FileSpan),
    },
    Import {
        origin: FileSpan,
        bindings: Option<Bindings>,
        /// A shared type alias can select a different implementation in each view.
        member: Option<FileSpan>,
    },
}

/// A titled edit plan in the captured physical document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditPlan {
    pub title: String,
    pub edits: Vec<SourceEdit>,
    pub target: Option<EditTarget>,
}

/// Generate an empty inherent implementation for a script type declaration.
pub fn generate_impl(
    view: &ProjectView,
    source: &SourceFile,
    selection: Span,
    cancel: &CancellationToken,
) -> Result<Option<EditPlan>, AnalysisError> {
    rewrite::plan(view, source, selection, Rewrite::Generate, cancel)
}

/// Negate a boolean condition and exchange two independently rechecked blocks.
pub fn invert_if(
    view: &ProjectView,
    source: &SourceFile,
    selection: Span,
    cancel: &CancellationToken,
) -> Result<Option<EditPlan>, AnalysisError> {
    rewrite::plan(view, source, selection, Rewrite::Invert, cancel)
}

/// Convert a single unguarded binding condition with an explicit fallback.
pub fn if_val_to_match(
    view: &ProjectView,
    source: &SourceFile,
    selection: Span,
    cancel: &CancellationToken,
) -> Result<Option<EditPlan>, AnalysisError> {
    rewrite::plan(view, source, selection, Rewrite::Match, cancel)
}

/// Extract one complete, independently typed operand on an unconditional path.
/// Missing syntax or semantic evidence withholds the edit; cancellation propagates.
pub fn extract(
    view: &ProjectView,
    source: &SourceFile,
    selection: Span,
    cancel: &CancellationToken,
) -> Result<Option<EditPlan>, AnalysisError> {
    local_plan(view, source, selection, Operation::Extract, cancel)
}

/// Inline an immutable local at its only read. The caret or exact selection
/// must identify the declaration name or read in this physical revision.
pub fn inline(
    view: &ProjectView,
    source: &SourceFile,
    selection: Span,
    cancel: &CancellationToken,
) -> Result<Option<EditPlan>, AnalysisError> {
    local_plan(view, source, selection, Operation::Inline, cancel)
}

fn local_plan(
    view: &ProjectView,
    source: &SourceFile,
    selection: Span,
    operation: Operation,
    cancel: &CancellationToken,
) -> Result<Option<EditPlan>, AnalysisError> {
    cancel.check()?;
    let Some(input) = view.physical_sources().file(source.id()) else {
        return Ok(None);
    };
    if input.revision() != source.revision() {
        return Ok(None);
    }
    let Some(site_range) = operation.range(input.text(), selection) else {
        return Ok(None);
    };
    let Some(module) = view.queries().analysis_at(source.id(), site_range.start) else {
        return Ok(None);
    };
    let syntax = module.syntax();
    let Some(site) = local::site(module, &syntax, site_range, operation, cancel)? else {
        return Ok(None);
    };
    let Some(body) = SelectedBody::at(module, site_range.start, cancel)? else {
        return Ok(None);
    };
    let file = body.queries(cancel);
    if !module.declarations_eligible(cancel)? {
        return Ok(None);
    }
    let plan = site.plan(view, &file, input, selection, cancel);
    cancel.check()?;
    Ok(plan)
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

/// A complete empty arm list owns the caret even when no safe edit exists.
#[derive(Debug)]
pub struct EmptyMatch {
    pub plan: Option<EditPlan>,
}

/// Select the list from syntax before checking its body. `None` means the
/// caret is outside an intact empty list, not that planning failed.
pub fn empty_match(
    view: &ProjectView,
    source: &SourceFile,
    at: usize,
    cancel: &CancellationToken,
) -> Result<Option<EmptyMatch>, AnalysisError> {
    let Some(module) = view.queries().analysis_at(source.id(), at) else {
        return Ok(None);
    };
    missing::empty_match(view, module, at, cancel)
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
    let entries = |request| {
        let Some(module) = view.queries().analysis_at(source.id(), span.start) else {
            return Ok(Vec::new());
        };
        Ok(missing::entries(view, module, span, request, cancel)?
            .into_iter()
            .collect())
    };
    match &diagnostic.kind {
        DiagnosticKind::InvalidStructInitializer { .. } => entries(Request::Fields),
        DiagnosticKind::NonExhaustiveEnumMatch {
            uncovered_variants, ..
        } => entries(Request::Diagnostic(uncovered_variants)),
        DiagnosticKind::UnknownName { .. }
        | DiagnosticKind::InvalidValueTarget { .. }
        | DiagnosticKind::UnknownType { .. }
        | DiagnosticKind::UnknownTypeAnnotation { .. }
        | DiagnosticKind::UnknownConstType { .. } => {
            import_fixes::plans(view, source, span, &diagnostic.kind, search, cancel)
        }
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
    let insertion = format!("#[allow({rule})]");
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
