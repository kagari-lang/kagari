//! Import only a missing head, leaving the authored application or call intact.

use super::{EditPlan, EditTarget};
use crate::{
    AnalyzerQueries,
    ide::imports::{self, CallArity, ImportQuery, ImportSuggestion, SourceEdit},
    sites::generics::GenericScopes,
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identifier::is_identifier,
    span::Span,
};
use kagari_hir::imports::catalog::LookupResult;
use kagari_sema::{
    aggregates::implementations::ImplementationSearchError,
    analysis::error::AnalysisError,
    db::{ModuleView, ProjectView},
    typeck::{GenericBounds, members::MemberQuery},
};
use kagari_source::{diagnostic::DiagnosticKind, identity::FileSpan, source::SourceFile};
use kagari_syntax::ast::{
    borrow::Ast,
    expr::{CallExpr, PathExpr},
    misc::{Name, Path},
    module::ModuleSyntax,
    views::{ExprView, TypeView},
    visit::NodeRef,
};
use kagari_types::{names::NameNamespace, scalar::BuiltinType, surface::builtin_type};

enum Usage<'a> {
    Value,
    Shorthand,
    Type,
    AppliedType(usize),
    AppliedConstructor(usize),
    Associated(&'a str, CallArity),
}

pub(super) fn plans(
    view: &ProjectView,
    source: &SourceFile,
    span: Span,
    diagnostic: &DiagnosticKind,
    search: imports::Search<'_>,
    cancel: &CancellationToken,
) -> Result<Vec<EditPlan>, AnalysisError> {
    let Some(module) = view.queries().analysis_at(source.id(), span.start) else {
        return Ok(Vec::new());
    };
    let syntax = module.syntax();
    let Some((query, usage)) = missing_head(module, &syntax, span, diagnostic, cancel)? else {
        return Ok(Vec::new());
    };
    let mut plans = Vec::new();
    for candidate in imports::suggestions(view, source, query, search, cancel)? {
        cancel.check()?;
        let member = match usage {
            Usage::AppliedConstructor(_) if !candidate.unit_constructor => continue,
            Usage::AppliedType(arity) | Usage::AppliedConstructor(arity) => {
                let Some(owner) = view.module_by_identity(candidate.target.module()) else {
                    continue;
                };
                // Count the declaration's binders, not the expanded alias target's.
                let mut declared = 0;
                for _ in owner.declarations().parameter_names(&candidate.target) {
                    cancel.check()?;
                    declared += 1;
                }
                if arity == 0 || arity != declared {
                    continue;
                }
                None
            }
            Usage::Associated(name, call) => {
                let Some(origin) = call_origin(view, module, &candidate, name, call, cancel)?
                else {
                    continue;
                };
                Some(origin)
            }
            Usage::Value | Usage::Shorthand | Usage::Type => None,
        };
        let target = Some(EditTarget::Import {
            origin: candidate.origin,
            bindings: candidate.bindings,
            member,
        });
        let (verb, edit) = match candidate.import {
            Some(edit) => ("Import", edit),
            None => (
                "Use",
                SourceEdit {
                    span: query.span,
                    text: if matches!(usage, Usage::Shorthand) {
                        format!("{}: {}", query.spelling, candidate.replacement)
                    } else {
                        candidate.replacement
                    },
                },
            ),
        };
        plans.push(EditPlan {
            title: format!("{verb} {}", candidate.path),
            edits: vec![edit],
            target,
        });
    }
    Ok(plans)
}

fn missing_head<'a>(
    module: ModuleView<'_>,
    syntax: &'a ModuleSyntax,
    span: Span,
    diagnostic: &DiagnosticKind,
    cancel: &CancellationToken,
) -> Result<Option<(ImportQuery<'a>, Usage<'a>)>, Cancelled> {
    let mut generics = GenericScopes::default();
    let mut heads = Vec::new();
    syntax.visit_owned(&mut |node| {
        let range = node.body_span();
        if cancel.check().is_err() || range.start > span.start || range.end < span.end {
            return false;
        }
        generics.enter(node);
        match (diagnostic, node) {
            (
                DiagnosticKind::UnknownType { .. }
                | DiagnosticKind::UnknownTypeAnnotation { .. }
                | DiagnosticKind::UnknownConstType { .. },
                NodeRef::Type(_),
            ) if range == span => {
                // A signature diagnostic covers the entire outer type, even
                // when only a nested argument has no binding.
                node.visit(&mut |child| {
                    if cancel.check().is_err() {
                        return false;
                    }
                    if let Some(head) = type_head(child) {
                        heads.push(head);
                    }
                    true
                });
            }
            (DiagnosticKind::UnknownName { .. }, NodeRef::CallExpr(call))
                if let Some(head) = call_head(call, span) =>
            {
                heads.push(head);
            }
            (DiagnosticKind::UnknownName { .. }, NodeRef::FieldInit(field))
                if field.is_shorthand()
                    && let Some(name) = field.name()
                    && name.body_span() == span =>
            {
                heads.push((name, Usage::Shorthand));
            }
            (DiagnosticKind::UnknownName { .. }, NodeRef::PathExpr(expr)) if range == span => {
                if let Some(path) = expr.path()
                    && path.body_span() == span
                    && matches!(path.data(), Path::Single(_))
                    && let Some(name) = path.terminal()
                {
                    heads.push((name, Usage::Value));
                }
            }
            (DiagnosticKind::InvalidValueTarget { .. }, NodeRef::PathExpr(expr))
                if range == span
                    && let Some(head) = constructor_head(expr) =>
            {
                heads.push(head);
            }
            _ => return true,
        }
        false
    });
    cancel.check()?;

    let names = module.names();
    let mut missing = None;
    for (head, usage) in heads {
        cancel.check()?;
        let spelling = head.source_text();
        let span = head.body_span();
        let namespace = match usage {
            Usage::Value | Usage::Shorthand | Usage::AppliedConstructor(_) => NameNamespace::Value,
            Usage::Type | Usage::AppliedType(_) | Usage::Associated(..) => NameNamespace::Type,
        };
        if !is_identifier(spelling)
            || namespace == NameNamespace::Type
                && (spelling == "Self"
                    || builtin_type(spelling).is_some_and(|ty| ty != BuiltinType::String)
                    || generics.binding(span.start, spelling, cancel)?.is_some())
            || !matches!(
                names
                    .catalog
                    .lookup_name(&names.items, spelling, namespace, cancel)?,
                LookupResult::Missing
            )
        {
            continue;
        }
        let query = ImportQuery {
            span,
            spelling,
            namespace,
            exact: true,
        };
        // A single diagnostic is not enough to choose between two missing heads.
        if missing.replace((query, usage)).is_some() {
            return Ok(None);
        }
    }
    Ok(missing)
}

// An unresolved `Tag::<T>` falls through to enum checking. Repair only
// that Value head, not an applied owner like `Tag<T>::item`.
fn constructor_head(expr: Ast<'_, PathExpr>) -> Option<(Ast<'_, Name>, Usage<'_>)> {
    let PathExpr::Applied(application) = expr.data() else {
        return None;
    };
    application.application_separator.as_ref()?;
    application.arguments.close.as_ref()?;
    let path = expr.path()?;
    if application.member.is_some() || !matches!(path.data(), Path::Single(_)) {
        return None;
    }
    let arity = application.arguments.arguments.entries.len();
    Some((path.terminal()?, Usage::AppliedConstructor(arity)))
}

fn call_head(call: Ast<'_, CallExpr>, span: Span) -> Option<(Ast<'_, Name>, Usage<'_>)> {
    let ExprView::PathExpr(expr) = call.callee()? else {
        return None;
    };
    let path = expr.path()?;
    let Path::Segmented(parts) = path.data() else {
        return None;
    };
    // `Type<T>::Variant` is not an inherent call. Call type arguments in
    // `Type::make::<T>()` belong to CallExpr, outside the callee path.
    if expr.body_span() != span || path.body_span() != span || parts.rest.len() != 1 {
        return None;
    }
    let member = path.terminal()?.source_text();
    Some((
        path.segments().next()?,
        Usage::Associated(member, CallArity::of(call)),
    ))
}

fn type_head(node: NodeRef<'_>) -> Option<(Ast<'_, Name>, Usage<'_>)> {
    let NodeRef::Type(ty) = node else { return None };
    let (path, usage) = match ty.view() {
        TypeView::Named(path) => (path, Usage::Type),
        TypeView::Applied(application) => {
            let args = application.arguments().data();
            args.close.as_ref()?;
            (
                application.path()?,
                Usage::AppliedType(args.arguments.entries.len()),
            )
        }
        _ => return None,
    };
    if !matches!(path.data(), Path::Single(_)) {
        return None;
    }
    Some((path.terminal()?, usage))
}

/// A name hit alone cannot establish visibility, a unique applicable impl,
/// or that an alias can be used without applying its own type parameters.
fn call_origin(
    view: &ProjectView,
    module: ModuleView<'_>,
    candidate: &ImportSuggestion,
    member: &str,
    call: CallArity,
    cancel: &CancellationToken,
) -> Result<Option<FileSpan>, AnalysisError> {
    let target = &candidate.target;
    let types = module.signature_declarations(cancel)?.imported_types();
    let alias = types.alias(target);
    if alias.is_some_and(|alias| alias.error.is_some() || !alias.parameters.is_empty()) {
        return Ok(None);
    }
    let Some(owner) = types
        .by_declaration(target)
        .filter(|owner| !owner.ty.is_unresolved())
    else {
        return Ok(None);
    };
    let aggregates = candidate.member_catalog(view, module, cancel)?;
    let catalog = aggregates.scope(cancel)?;
    let query = MemberQuery {
        aggregates: &catalog,
        receiver: &owner.ty,
        assumptions: &GenericBounds::default(),
        cancel,
    };
    let mut found = None;
    for method in catalog.inherent_methods_for(&owner.ty, cancel) {
        let method = method?;
        let function = &method.function;
        if function.name != member {
            continue;
        }
        let substitution = match query.associated_candidate(method, module.identity()) {
            Ok(Some(substitution)) => substitution,
            Ok(None) => continue,
            Err(ImplementationSearchError::LimitExceeded) => return Ok(None),
            Err(ImplementationSearchError::Cancelled) => return Err(Cancelled.into()),
        };
        if found.is_some()
            || !call.accepts_method(
                function.params.len(),
                &function.generic_params,
                alias.map(|_| &substitution),
                cancel,
            )?
        {
            return Ok(None);
        }
        found = Some(method.site.origin);
    }
    Ok(found)
}
