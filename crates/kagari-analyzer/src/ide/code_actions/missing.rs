//! Append to a checked braced constructor or match without touching written entries.

use super::{EditPlan, EditTarget, EmptyMatch};
use crate::{
    file::{FileQueries, SelectedBody},
    ide::{
        constructors::{self, FieldOwner},
        cursor,
        imports::{self, SourceEdit},
        placeholder::CoreTodo,
    },
    scope::ScopeIndex,
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identifier::is_identifier,
    identity::definition::DefinitionId,
    span::Span,
};
use kagari_hir::{
    hir::{
        expr::ExprKind,
        ids::{BodyOwner, ExprId},
    },
    imports::catalog::LookupResult,
};
use kagari_sema::{
    analysis::error::AnalysisError,
    db::{ModuleView, ProjectView},
    declarations::DeclarationId,
};
use kagari_syntax::{
    ast::{
        borrow::Ast,
        expr::{FieldInitList, MatchArmList},
        visit::NodeRef,
    },
    parser::ParseLimits,
};
use kagari_types::{
    names::NameNamespace,
    scalar::BuiltinType,
    surface::builtin_type,
    ty::{Ty, TyKind},
};
use std::collections::HashSet;

const TODO: &str = "__todo";

pub(super) enum Request<'a> {
    Fields,
    Diagnostic(&'a [String]),
    Empty(NodeRef<'a>),
}

fn complete(list: Ast<'_, MatchArmList>) -> bool {
    list.data().open.as_ref().is_some() && list.data().close.as_ref().is_some()
}

fn arms_fit(limits: ParseLimits) -> bool {
    // Reserve list, arm, payload rest and call with its callee and arguments.
    limits.max_nesting >= 4 && limits.max_tree_depth >= 12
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
    let plan = if arms_fit(limits) {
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
                            limits.max_nesting >= 2 && limits.max_tree_depth >= 8
                        }
                        NodeRef::MatchExpr(expr) => complete(expr.arms()) && arms_fit(limits),
                        _ => false,
                    };
                    (fits && node.body_span() == range).then_some(node)
                },
            )?,
        };
        return match (node, scrutinee) {
            (Some(NodeRef::StructExpr(literal)), None) => {
                fields(&file, id, literal.field_list(), cancel)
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
    let scope = file.bindings_in_scope(at, at);
    let locals = constructors::shorthand_values(scope.visible);
    let substitution = owner.substitution();
    let mut parts = Vec::new();
    let mut unfinished = false;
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
            unfinished = true;
            parts.push(format!("{}: {TODO}", field.name));
        }
    }
    // A named variant may have reported an unknown label or duplicate
    // instead of a missing one. The diagnostic text is never a selector.
    if !written.is_empty()
        || parts.is_empty()
        || unfinished && !free(file, &scope.occupied, cancel)?
    {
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
    let title = if unfinished {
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
        EditTarget::Declaration(id.clone(), target.origin),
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
    let TyKind::Enum(owner) = ty.kind() else {
        return Ok(None);
    };
    let catalog = file.facts().aggregates.scope(cancel)?;
    let Some(enumeration) = catalog.enumeration(&owner.declaration) else {
        return Ok(None);
    };
    if names.is_empty() || ty.is_unresolved() {
        return Ok(None);
    }
    let facts = file.facts();
    // The closing brace is outside every written arm's pattern bindings.
    let at = list.body_span().end - 1;
    let (_, mut occupied) = ScopeIndex::at(facts.lowered, facts.names, at, at, cancel);
    if let Some(BodyOwner::Function(id)) = file.body_owner() {
        let Some(function) = facts.typed.signatures().function(id) else {
            return Ok(None);
        };
        for parameter in &function.generic_params {
            cancel.check()?;
            occupied.insert(&parameter.name);
        }
    }
    let todo = CoreTodo::resolve(file.module, cancel)?;
    let Some((call, target)) = todo.call(|name| occupied.contains(name)) else {
        return Ok(None);
    };
    let Some((path, head)) = enum_path(view, file, &owner.declaration, ty, &occupied, cancel)?
    else {
        return Ok(None);
    };
    let origin = |id: &DefinitionId| {
        view.declaration(&DeclarationId::Definition(id.clone()))
            .map(|d| d.origin)
    };
    let (Some(path_origin), Some(todo_origin)) = (origin(&head), origin(target)) else {
        return Ok(None);
    };
    // The checker emits uncovered variants in declaration order. Even a
    // previously written constructor may have partial or guarded coverage.
    let mut missing = names.iter().peekable();
    let mut parts = Vec::new();
    for variant in &enumeration.variants {
        cancel.check()?;
        if missing.next_if(|name| *name == &variant.name).is_none() {
            continue;
        }
        if !is_identifier(&variant.name) {
            return Ok(None);
        }
        parts.push(format!(
            "{path}::{}{} => {call}",
            variant.name,
            constructors::pattern_suffix(variant)
        ));
    }
    if missing.next().is_some() {
        return Ok(None);
    }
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
            enumeration: enumeration.declaration.origin,
            path: (head, path_origin),
            todo: (target.clone(), todo_origin),
        },
        "Add missing match arms with TODOs",
        parts,
    ))
}

fn enum_path(
    view: &ProjectView,
    file: &FileQueries<'_>,
    owner: &DefinitionId,
    expected: &Ty,
    occupied: &HashSet<&str>,
    cancel: &CancellationToken,
) -> Result<Option<(String, DefinitionId)>, AnalysisError> {
    let names = file.module.names();
    // A re-export can rename a type before the local import, including
    // through a glob. Confirm the actual binding in the consuming module.
    let visible = names.catalog.scope_spellings(&names.items);
    for name in owner.name().into_iter().chain(visible) {
        cancel.check()?;
        if name != "_"
            && is_identifier(name)
            && !occupied.contains(name)
            && !matches!(builtin_type(name), Some(ty) if ty != BuiltinType::String)
            && let Some(id) = imports::resolve(file.module, name, NameNamespace::Type, cancel)?
            && constructors::denotes_enum(file, &id, owner, expected)
        {
            return Ok(Some((name.to_owned(), id)));
        }
    }
    // A new foreign path can change package participation and trait
    // selection. Use a qualified path only inside an existing dependency.
    let package = owner.module().package();
    if package != file.module.identity().package()
        && names
            .imports
            .dependencies
            .binary_search_by(|module| module.package().cmp(package))
            .is_err()
    {
        return Ok(None);
    }
    Ok(constructors::qualified_enum(view, file, owner, cancel)?
        .filter(|path| {
            path.split_once("::")
                .is_some_and(|(root, _)| !occupied.contains(root))
        })
        .map(|path| (path, owner.clone())))
}

fn free(
    file: &FileQueries<'_>,
    occupied: &HashSet<&str>,
    cancel: &CancellationToken,
) -> Result<bool, Cancelled> {
    let names = file.facts().names;
    Ok(!occupied.contains(TODO)
        && matches!(
            names
                .catalog
                .lookup_name(&names.items, TODO, NameNamespace::Value, cancel)?,
            LookupResult::Missing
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
