//! Type edits shared by inlay hints and selected-binding code actions.

use crate::{
    AnalyzerQueries,
    file::{FileFacts, FileQueries, SelectedBody},
    ide::imports::SourceEdit,
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    span::Span,
};
use kagari_hir::hir::{
    expr::{ExprKind, literal::LiteralKind, ops::PrefixOp},
    ids::{BodyOwner, ExprId},
    pattern::PatternKind,
    stmt::StmtKind,
};
use kagari_sema::{
    analysis::error::AnalysisError,
    db::{ModuleView, ProjectView},
    resolver::resolved::ResolvedName,
    typeck::table::CallTarget,
};
use kagari_source::{literal::numeric_literal_parts, source::SourceFile};
use kagari_syntax::{ast::visit::NodeRef, parser::ParseLimits};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use source::{Scope, SourceTypes};
use std::collections::BTreeMap;

pub(super) mod source;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy)]
pub(super) struct BindingSite {
    pub(super) pattern: Span,
    pub(super) levels: usize,
}

/// A generated type may be deeper than its source alias. Carry conservative
/// headroom during the existing syntax traversal, with no per-site reparse.
pub(super) fn limits(module: ModuleView<'_>) -> ParseLimits {
    let mut limits = module.syntax().physical_parse().options().limits;
    if module.source().inline_range().is_some() {
        // External module path segments cost nothing in this parse. Counting
        // them too is a safe upper bound on the number of inline parents.
        let ancestors = module.identity().path_len();
        limits.max_nesting = limits.max_nesting.saturating_sub(ancestors);
        limits.max_tree_depth = limits
            .max_tree_depth
            .saturating_sub(ancestors.saturating_mul(2));
    }
    limits
}

pub(super) fn inside(mut limits: ParseLimits, node: NodeRef<'_>) -> ParseLimits {
    // A surrounding expression may enter the expression, prefix and
    // block/if guards. Account for its syntax wrapper as well as the node.
    if node.expression().is_some() {
        limits.max_nesting = limits.max_nesting.saturating_sub(3);
    }
    limits.max_tree_depth = limits.max_tree_depth.saturating_sub(2);
    limits
}

impl BindingSite {
    pub(super) fn new(pattern: Span, limits: ParseLimits) -> Self {
        // One guarded type entry per level. An applied type also wraps
        // its arguments in a list. Reserve the annotation and terminal path.
        let levels = limits
            .max_nesting
            .min(limits.max_tree_depth.saturating_sub(3) / 2);
        Self { pattern, levels }
    }
}

/// Accepts disjoint, source-ordered unannotated patterns selected by the viewport.
/// The key is the physical byte offset at the end of the binding name.
pub(super) fn for_body(
    view: &ProjectView,
    file: &FileQueries<'_>,
    bindings: &[BindingSite],
    cancel: &CancellationToken,
) -> Result<BTreeMap<usize, SourceEdit>, AnalysisError> {
    if bindings.is_empty() {
        return Ok(BTreeMap::new());
    }
    edits(view, file, bindings, None, cancel)
}

/// An empty replacement removes an annotation. Selection may cover the header
/// or the full statement, but not just an expression inside its initializer.
pub(super) fn at(
    view: &ProjectView,
    source: &SourceFile,
    selection: Span,
    cancel: &CancellationToken,
) -> Result<Option<SourceEdit>, AnalysisError> {
    cancel.check()?;
    if source.text().get(selection.start..selection.end).is_none()
        || !view
            .physical_sources()
            .file(source.id())
            .is_some_and(|input| input.revision() == source.revision())
    {
        return Ok(None);
    }
    let Some(module) = view.queries().analysis_at(source.id(), selection.start) else {
        return Ok(None);
    };
    let syntax = module.syntax();
    let root = NodeRef::ModuleBody(syntax.body());
    let Some((site, annotation)) = selected(root, selection, limits(module), cancel)? else {
        return Ok(None);
    };
    let Some(body) = SelectedBody::at(module, site.pattern.start, cancel)? else {
        return Ok(None);
    };
    let edits = edits(view, &body.queries(cancel), &[site], annotation, cancel)?;
    Ok(edits.into_values().next())
}

fn selected(
    mut node: NodeRef<'_>,
    selection: Span,
    mut limits: ParseLimits,
    cancel: &CancellationToken,
) -> Result<Option<(BindingSite, Option<Span>)>, Cancelled> {
    loop {
        cancel.check()?;
        limits = inside(limits, node);
        if let NodeRef::BindingStmt(binding) = node
            && let Some(pattern) = binding.pattern()
            && binding.initializer().is_some()
            && binding.data().terminator.as_ref().is_some()
        {
            let pattern = pattern.body_span();
            let annotation = binding.ty().map(|ty| ty.body_span());
            if binding.data().annotation.is_some() == annotation.is_some()
                && (selection == binding.body_span()
                    || selection.end <= annotation.unwrap_or(pattern).end)
            {
                return Ok(Some((BindingSite::new(pattern, limits), annotation)));
            }
        }
        let mut found = None;
        for child in node.children() {
            cancel.check()?;
            let span = child.body_span();
            if span.start <= selection.start && selection.end <= span.end {
                found = Some(child);
                break;
            }
        }
        let Some(child) = found else { return Ok(None) };
        node = child;
    }
}

fn edits(
    view: &ProjectView,
    file: &FileQueries<'_>,
    bindings: &[BindingSite],
    annotation: Option<Span>,
    cancel: &CancellationToken,
) -> Result<BTreeMap<usize, SourceEdit>, AnalysisError> {
    cancel.check()?;
    let mut result = BTreeMap::new();
    let facts = file.facts();
    let Some(owner @ BodyOwner::Function(id)) = file.body_owner() else {
        return Ok(result);
    };
    let Some(function) = facts.typed.signatures().function(id) else {
        return Ok(result);
    };
    if !facts.typed.body(owner).is_some_and(|body| body.is_valid())
        || !file.module.declarations_eligible(cancel)?
    {
        return Ok(result);
    }

    // An inner method binder may hide an inherited impl binder.
    let binders = function
        .generic_params
        .iter()
        .map(|binder| (binder.name.as_str(), &binder.identity))
        .collect();
    let module = &facts.lowered.module;
    let types = facts.typed.type_table();
    for (_, statement) in module.nodes.body_statements(owner) {
        cancel.check()?;
        let StmtKind::Binding {
            pattern,
            ty,
            initializer,
            else_block: None,
            ..
        } = statement.kind
        else {
            continue;
        };
        if ty.is_some() != annotation.is_some() {
            continue;
        }
        let PatternKind::Name { local } = module.pattern(pattern).kind else {
            continue;
        };
        // HIR erases grouping. The entire written pattern must be this name.
        let name = module.local_span(local);
        let index = bindings.partition_point(|site| site.pattern.start < name.start);
        let Some(site) = bindings.get(index).filter(|site| site.pattern == name) else {
            continue;
        };
        let source = SourceTypes {
            levels: site.levels,
            view,
            module: file.module,
            declarations: facts.declarations,
            scope: Scope::Local(&binders),
            cancel,
        };
        let Some(ty) = types.local_type(local) else {
            continue;
        };
        if ty.is_unresolved()
            || ty.is_never()
            || ty.contains_projection()
            || ty.contains_self_type()
            || ty.contains_interface()
            || !independent(facts, initializer, &ty, cancel)
        {
            continue;
        }
        if let Some(spelling) = source.ty(&ty)
            && let Some(edit) = edit(file.module.source().text(), name, annotation, spelling)
        {
            result.insert(name.end, edit);
        }
    }
    cancel.check()?;
    Ok(result)
}

fn edit(text: &str, name: Span, annotation: Option<Span>, spelling: String) -> Option<SourceEdit> {
    if let Some(ty) = annotation {
        // Preserve trivia and avoid dropping comments, holes or a dependency
        // path that may be the only reference admitting an implementation.
        let separator = text.get(name.end..ty.start)?;
        if separator.trim() != ":" || text.get(ty.start..ty.end)? != spelling {
            return None;
        }
        return Some(SourceEdit {
            span: Span::new(name.end, ty.end),
            text: String::new(),
        });
    }
    // Adjacent punctuation can otherwise lex as >=, >>= or !=.
    let space = if text.as_bytes().get(name.end) == Some(&b'=') {
        " "
    } else {
        ""
    };
    Some(SourceEdit {
        span: Span::new(name.end, name.end),
        text: format!(": {spelling}{space}"),
    })
}

/// Checked expression types alone cannot prove that removing an expected
/// type preserves inference. Admit initializers that determine their own type,
/// following only tuple and array components, never nested blocks or bodies.
fn independent(facts: FileFacts<'_>, id: ExprId, ty: &Ty, cancel: &CancellationToken) -> bool {
    let types = facts.typed.type_table();
    if cancel.check().is_err()
        || types.expr_type(id).as_ref() != Some(ty)
        || types.interface_coercion(id).is_some()
        || types.callable_coercion(id).is_some()
    {
        return false;
    }
    let module = &facts.lowered.module;
    match module.expr(id).kind {
        ExprKind::Literal(literal) => match literal.kind {
            LiteralKind::Number | LiteralKind::Float => {
                numeric_literal_parts(&literal.text).1.is_some()
                    || matches!(
                        (literal.kind, ty.kind()),
                        (LiteralKind::Number, TyKind::Builtin(BuiltinType::I32))
                            | (LiteralKind::Float, TyKind::Builtin(BuiltinType::F64))
                    )
            }
            _ => true,
        },
        ExprKind::Prefix {
            op: PrefixOp::Neg,
            expr,
        } => {
            matches!(module.expr(expr).kind, ExprKind::Literal(_))
                && independent(facts, expr, ty, cancel)
        }
        ExprKind::InterpolatedString(_) => true,
        ExprKind::Name { .. } => matches!(
            facts.names.expr_resolution(id),
            Some(ResolvedName::Param(_) | ResolvedName::Const(_) | ResolvedName::Static(_))
        ),
        ExprKind::Call { .. } => types.call_resolution(id).is_some_and(|call| {
            matches!(
                call.target,
                CallTarget::Function(_) | CallTarget::SourceFunction(_)
            ) && call.receiver.is_none()
                && call.type_arguments.is_empty()
                && call
                    .signature
                    .is_some_and(|signature| signature.return_type == *ty)
        }),
        ExprKind::StructInit { .. } => {
            matches!(ty.kind(), TyKind::Struct(nominal) | TyKind::ValueStruct(nominal)
                if nominal.arguments.is_empty())
                && types.struct_init(id).is_some()
        }
        ExprKind::Tuple(values) => match ty.kind() {
            TyKind::Builtin(BuiltinType::Unit) => values.is_empty(),
            TyKind::Tuple(items) => {
                values.len() == items.len()
                    && values
                        .iter()
                        .zip(items)
                        .all(|(value, item)| independent(facts, value, item, cancel))
            }
            _ => false,
        },
        ExprKind::Array {
            elements,
            element_type,
        } => {
            matches!(ty.kind(), TyKind::Array(item)
                if (element_type.is_some() || !elements.is_empty())
                    && elements.iter().all(|element| independent(facts, element, item, cancel)))
        }
        _ => false,
    }
}
