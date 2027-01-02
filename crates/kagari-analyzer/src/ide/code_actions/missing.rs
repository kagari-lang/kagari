//! Append to a checked braced constructor or match without touching written entries.

use super::{EditPlan, EditTarget, EmptyMatch};
use crate::{
    file::{FileQueries, SelectedBody},
    ide::{
        constructors::{self, FieldOwner},
        cursor,
        enum_arms::{ArmPlan, Selection, plan_enum_arms},
        imports::SourceEdit,
        placeholder::CoreTodo,
    },
};
use kagari_base::{cancellation::CancellationToken, identifier::is_identifier, span::Span};
use kagari_hir::hir::{expr::ExprKind, ids::ExprId};
use kagari_sema::{
    analysis::error::AnalysisError,
    db::{ModuleView, ProjectView},
    declarations::DeclarationId,
};
use kagari_syntax::ast::{
    borrow::Ast,
    expr::{FieldInitList, MatchArmList},
    visit::NodeRef,
};
use kagari_types::ty::Ty;
use std::collections::HashSet;

pub(super) enum Request<'a> {
    Fields,
    Diagnostic(&'a [String]),
    Empty(NodeRef<'a>),
}

fn complete(list: Ast<'_, MatchArmList>) -> bool {
    list.data().open.as_ref().is_some() && list.data().close.as_ref().is_some()
}

pub(super) fn empty_match(
    view: &ProjectView,
    module: ModuleView<'_>,
    at: usize,
    cancel: &CancellationToken,
) -> Result<Option<EmptyMatch>, AnalysisError> {
    let span = Span::new(at, at);
    let syntax = module.syntax();
    let Some((node, limits)) = cursor::covering(
        NodeRef::ModuleBody(syntax.body()),
        span,
        cursor::limits(module),
        cancel,
        |node, limits| {
            let NodeRef::MatchExpr(expr) = node else {
                return None;
            };
            let list = expr.arms();
            let braces = list.body_span();
            (braces.start < at
                && at < braces.end
                && list.data().arms.entries.is_empty()
                && complete(list))
            .then_some((node, limits))
        },
    )?
    else {
        return Ok(None);
    };
    let plan = if cursor::match_arms_fit(limits) {
        entries(view, module, span, Request::Empty(node), cancel)?
    } else {
        None
    };
    Ok(Some(EmptyMatch { plan }))
}

pub(super) fn entries(
    view: &ProjectView,
    module: ModuleView<'_>,
    span: Span,
    request: Request<'_>,
    cancel: &CancellationToken,
) -> Result<Option<EditPlan>, AnalysisError> {
    let syntax = module.syntax();
    if !module.declarations_eligible(cancel)? {
        return Ok(None);
    }
    let Some(body) = SelectedBody::at(module, span.start, cancel)? else {
        return Ok(None);
    };
    let file = body.queries(cancel);
    let Some(owner) = file.body_owner() else {
        return Ok(None);
    };
    let facts = file.facts();
    let hir = &facts.lowered.module;
    for (id, range) in hir.nodes.body_expression_sites(owner) {
        cancel.check()?;
        let scrutinee = match (&request, hir.expr(id).kind) {
            (Request::Fields, ExprKind::StructInit { base: None, .. }) if range == span => None,
            (Request::Diagnostic(names), ExprKind::Match { scrutinee, .. })
                if hir.expr_span(scrutinee) == span =>
            {
                Some((*names, scrutinee))
            }
            (Request::Empty(node), ExprKind::Match { scrutinee, .. })
                if node.body_span() == range =>
            {
                let Some(names) =
                    constructors::uncovered(&file, owner, hir.expr_span(scrutinee), cancel)?
                else {
                    return Ok(None);
                };
                Some((names, scrutinee))
            }
            _ => continue,
        };
        if syntax
            .physical_parse()
            .diagnostics()
            .iter()
            .any(|diagnostic| {
                diagnostic
                    .span
                    .is_none_or(|site| site.start <= range.end && range.start <= site.end)
            })
        {
            return Ok(None);
        }
        let node = match request {
            Request::Empty(node) => Some(node),
            _ => cursor::covering(
                NodeRef::ModuleBody(syntax.body()),
                range,
                cursor::limits(module),
                cancel,
                |node, limits| {
                    let fits = match node {
                        NodeRef::StructExpr(_) => {
                            // Reserve a qualified call, including its argument list.
                            limits.max_nesting >= 4 && limits.max_tree_depth >= 12
                        }
                        NodeRef::MatchExpr(expr) => {
                            complete(expr.arms()) && cursor::match_arms_fit(limits)
                        }
                        _ => false,
                    };
                    (fits && node.body_span() == range).then_some(node)
                },
            )?,
        };
        return match (node, scrutinee) {
            (Some(NodeRef::StructExpr(literal)), None) => {
                fields(view, &file, id, literal.field_list(), cancel)
            }
            (Some(NodeRef::MatchExpr(expr)), Some((names, value))) => {
                let Some(ty) = facts.typed.type_table().expr_type(value) else {
                    return Ok(None);
                };
                arms(view, &file, &ty, expr.arms(), names, cancel)
            }
            _ => Ok(None),
        };
    }
    Ok(None)
}

fn fields(
    view: &ProjectView,
    file: &FileQueries<'_>,
    id: ExprId,
    list: Ast<'_, FieldInitList>,
    cancel: &CancellationToken,
) -> Result<Option<EditPlan>, AnalysisError> {
    let Some(owner) = FieldOwner::checked(file, id) else {
        return Ok(None);
    };
    if list.update_base().is_some() || list.data().close.as_ref().is_none() {
        return Ok(None);
    }
    let mut written = HashSet::new();
    let mut last = None;
    for entry in list.fields() {
        cancel.check()?;
        let Some(name) = entry.name() else {
            return Ok(None);
        };
        if !written.insert(name.source_text()) {
            return Ok(None);
        }
        last = Some(entry.body_span());
    }
    let at = list.body_span().start;
    let mut scope = file.bindings_in_scope(at, at);
    let locals = constructors::shorthand_values(scope.visible);
    let substitution = owner.substitution();
    let mut parts = Vec::new();
    let mut todo = None;
    for field in owner.fields(file, cancel)? {
        cancel.check()?;
        if !field.visible || !is_identifier(field.name) {
            return Ok(None);
        }
        if written.remove(field.name) {
            continue;
        }
        if let Some(local) = locals.get(field.name)
            && constructors::field_type(field.ty, substitution.as_ref(), cancel)?.as_ref()
                == Some(local)
        {
            parts.push(field.name.to_owned());
        } else {
            if todo.is_none() {
                todo = CoreTodo::checked(view, file, &mut scope.occupied, cancel)?;
            }
            let Some(placeholder) = &todo else {
                return Ok(None);
            };
            parts.push(format!("{}: {}", field.name, placeholder.call));
        }
    }
    // A named variant may have reported an unknown label or duplicate
    // instead of a missing one. The diagnostic text is never a selector.
    if !written.is_empty() || parts.is_empty() {
        return Ok(None);
    }
    let catalog = file.facts().aggregates.scope(cancel)?;
    let Some(target) = catalog
        .structure(owner.declaration)
        .map(|s| &s.declaration)
        .or_else(|| catalog.variant(owner.declaration).map(|v| &v.declaration))
    else {
        return Ok(None);
    };
    let trailing = list
        .data()
        .entries
        .entries
        .last()
        .is_some_and(|e| e.separator.is_some());
    let title = if todo.is_some() {
        "Fill missing fields with TODOs"
    } else {
        "Fill missing fields"
    };
    let DeclarationId::Definition(id) = &target.id else {
        return Ok(None);
    };
    Ok(append(
        file.module.source().text(),
        NodeRef::FieldInitList(list),
        last,
        trailing,
        EditTarget::Fields {
            constructor: (id.clone(), target.origin),
            applied: owner.applied,
            todo: todo.map(|item| item.target),
        },
        title,
        parts,
    ))
}

fn arms(
    view: &ProjectView,
    file: &FileQueries<'_>,
    ty: &Ty,
    list: Ast<'_, MatchArmList>,
    names: &[String],
    cancel: &CancellationToken,
) -> Result<Option<EditPlan>, AnalysisError> {
    // The closing brace is outside all written arm bindings.
    let at = list.body_span().end - 1;
    let catalog = file.facts().aggregates.scope(cancel)?;
    let Some(ArmPlan {
        enumeration,
        expansion: Some(expansion),
    }) = plan_enum_arms(
        view,
        file,
        &catalog,
        ty,
        at,
        Selection::Uncovered(names),
        cancel,
    )?
    else {
        return Ok(None);
    };
    let trailing = list
        .data()
        .arms
        .entries
        .last()
        .is_some_and(|e| e.separator.is_some());
    let mut last = None;
    for arm in list.arms() {
        cancel.check()?;
        last = Some(arm.body_span());
    }
    Ok(append(
        file.module.source().text(),
        NodeRef::MatchArmList(list),
        last,
        trailing,
        EditTarget::MatchArms {
            applied: ty.clone(),
            enumeration,
            path: expansion.path,
            todo: expansion.todo,
        },
        "Add missing match arms with TODOs",
        expansion.parts,
    ))
}

fn append(
    source: &str,
    list: NodeRef<'_>,
    last: Option<Span>,
    trailing: bool,
    target: EditTarget,
    title: &str,
    parts: Vec<String>,
) -> Option<EditPlan> {
    let span = list.body_span();
    let close = span.end.checked_sub(1)?;
    let body = source.get(span.start..close)?;
    let start = |offset| source[..offset].rfind('\n').map_or(0, |i| i + 1);
    let insert = |at, text| SourceEdit {
        span: Span::new(at, at),
        text,
    };
    let mut edits = Vec::new();
    let needs = last.filter(|_| !trailing);
    if body.contains('\n') && source[start(close)..close].trim().is_empty() {
        if let Some(entry) = needs {
            edits.push(insert(entry.end, ",".into()));
        }
        let base = &source[start(close)..close];
        let indent = last
            .map(|entry| &source[start(entry.start)..entry.start])
            .filter(|prefix| prefix.trim().is_empty() && prefix.len() > base.len())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                format!("{base}{}", if base.contains('\t') { "\t" } else { "    " })
            });
        let nl = if body.contains("\r\n") { "\r\n" } else { "\n" };
        let mut addition = String::new();
        for part in parts {
            addition.push_str(&indent);
            addition.push_str(&part);
            addition.push(',');
            addition.push_str(nl);
        }
        edits.push(insert(start(close), addition));
    } else {
        let at = span.start + body.trim_end().len();
        let mut addition = if needs.is_some() {
            ", ".to_owned()
        } else {
            " ".to_owned()
        };
        addition.push_str(&parts.join(", "));
        if trailing {
            addition.push(',');
        }
        if at == close {
            addition.push(' ');
        }
        edits.push(insert(at, addition));
    }
    Some(EditPlan {
        title: title.into(),
        edits,
        target: Some(target),
    })
}
