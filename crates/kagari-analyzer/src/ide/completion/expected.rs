//! Checked destination types for contextual completion ranking.

use super::{
    context::{CompletionSite, NameRole, SiteKind},
    struct_fields,
};
use crate::{file::FileQueries, ide::signature::argument_at};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_hir::hir::ids::HirOwner;
use kagari_sema::{
    analysis::error::AnalysisError, db::ModuleView, typeck::table::TypeReferenceFacts,
};
use kagari_syntax::{
    ast::{
        borrow::{Ast, AstNode},
        expr::BinaryOp,
        misc::GenericArgList,
        stmt::AssignmentOp,
        views::{ConditionView, ExprView, TypeView},
        visit::NodeRef,
    },
    token::TokenKind,
};
use kagari_types::{
    scalar::BuiltinType,
    surface::builtin_type,
    ty::{Ty, TyKind},
};

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Destination {
    pub(super) ty: Ty,
    pub(super) name: Option<String>,
}

impl Destination {
    fn unnamed(ty: Ty) -> Self {
        Self { ty, name: None }
    }

    fn condition(condition: Option<ConditionView<'_>>, value: Option<Span>) -> Option<Self> {
        let expression = match condition {
            None => None,
            Some(ConditionView::Expression(expression)) => Some(expression),
            Some(ConditionView::Binding(_)) => return None,
        };
        same_expression(expression, value).then(|| Self::unnamed(Ty::builtin(BuiltinType::Bool)))
    }
}

pub(super) fn at(
    module: ModuleView<'_>,
    site: &CompletionSite<'_>,
    body: Option<&FileQueries<'_>>,
    cancel: &CancellationToken,
) -> Result<Option<Destination>, AnalysisError> {
    // A postfix expression can lack a receiver node during recovery.
    // Its destination does not describe the value before the operator.
    if matches!(
        site.following,
        Some(TokenKind::Dot | TokenKind::LBracket | TokenKind::Question)
    ) {
        return Ok(None);
    }
    if !matches!(
        site.kind,
        SiteKind::Names(
            NameRole::Expression | NameRole::Statement | NameRole::Condition | NameRole::AfterIf
        ) | SiteKind::Member(_)
            | SiteKind::Path {
                role: NameRole::Expression,
                ..
            }
    ) {
        return Ok(None);
    }
    let mut components = Vec::new();
    let Some(destination) = enclosing_destination(module, site, body, &mut components, cancel)?
    else {
        return Ok(None);
    };
    if components.is_empty() {
        return Ok(Some(destination));
    }
    // Walk back down from the checked destination. Its name belongs to
    // the whole argument or field, not to any of its components.
    let mut ty = &destination.ty;
    let offset = site.replacement.start;
    for node in components.into_iter().rev() {
        let next = match (node, ty.kind()) {
            (NodeRef::TupleExpr(tuple), TyKind::Tuple(items)) => {
                items.get(tuple.element_slot(offset))
            }
            (NodeRef::ArrayExpr(array), TyKind::Array(item)) => array
                .semicolon()
                .is_none_or(|semi| offset <= semi.body_span().start)
                .then_some(item.as_ref()),
            (NodeRef::ClosureExpr(closure), TyKind::Function { result, .. }) => {
                if closure.is_async() {
                    module.declarations().future_output(result)
                } else {
                    Some(result.as_ref())
                }
            }
            (NodeRef::AsyncBlockExpr(_), _) => module.declarations().future_output(ty),
            _ => None,
        };
        let Some(next) = next else { return Ok(None) };
        ty = next;
    }
    Ok(Some(Destination::unnamed(ty.clone())))
}

fn enclosing_destination<'a>(
    module: ModuleView<'_>,
    site: &CompletionSite<'a>,
    body: Option<&FileQueries<'_>>,
    components: &mut Vec<NodeRef<'a>>,
    cancel: &CancellationToken,
) -> Result<Option<Destination>, AnalysisError> {
    let previous = site.previous.map(|token| token.lexical_kind());
    let mut value = None;
    let mut returning = false;
    for (index, &node) in site.enclosing.iter().enumerate().rev() {
        cancel.check()?;
        // An explicit return crosses statements and intermediate expressions
        // directly to its innermost callable.
        if returning
            && !matches!(
                node,
                NodeRef::ClosureExpr(_)
                    | NodeRef::AsyncBlockExpr(_)
                    | NodeRef::FnDef(_)
                    | NodeRef::MethodDef(_)
            )
        {
            continue;
        }
        // A missing expression has no HIR position. Its preceding separator still
        // identifies the destination even when the operator has its own node.
        let in_value = |expression, separator| {
            same_expression(expression, value) && (value.is_some() || previous == Some(separator))
        };
        let annotation = match node {
            // A grouped receiver can hide the dot behind a closing parenthesis.
            NodeRef::FieldExpr(_) if value.is_some() => return Ok(None),
            NodeRef::PathExpr(_)
            | NodeRef::FieldExpr(_)
            | NodeRef::ParenExpr(_)
            | NodeRef::Literal(_) => {
                value = Some(node.body_span());
                continue;
            }
            NodeRef::TupleExpr(_) | NodeRef::ArrayExpr(_) => {
                if value.is_none()
                    && !matches!(
                        previous,
                        Some(TokenKind::LParen | TokenKind::LBracket | TokenKind::Comma)
                    )
                {
                    return Ok(None);
                }
                // An empty pair of parentheses becomes grouping when a
                // single expression is inserted without a comma.
                if !matches!(node, NodeRef::TupleExpr(tuple) if tuple.data().elements.entries.is_empty())
                {
                    components.push(node);
                }
                value = Some(node.body_span());
                continue;
            }
            NodeRef::ClosureExpr(closure)
                if returning
                    || in_value(closure.body(), TokenKind::Pipe)
                    || in_value(closure.body(), TokenKind::PipePipe) =>
            {
                returning = false;
                components.push(node);
                value = Some(node.body_span());
                continue;
            }
            NodeRef::AsyncBlockExpr(block)
                if returning
                    || block
                        .body()
                        .is_some_and(|body| Some(body.body_span()) == value) =>
            {
                returning = false;
                components.push(node);
                value = Some(node.body_span());
                continue;
            }
            NodeRef::BindingStmt(binding) if in_value(binding.initializer(), TokenKind::Eq) => {
                binding.ty().map(|ty| ty.body_span())
            }
            NodeRef::ConstDef(item) if in_value(item.initializer(), TokenKind::Eq) => {
                item.ty().map(|ty| ty.body_span())
            }
            NodeRef::StaticDef(item) if in_value(item.initializer(), TokenKind::Eq) => {
                item.ty().map(|ty| ty.body_span())
            }
            NodeRef::CallExpr(_) => {
                let Some(body) = body else {
                    return Ok(None);
                };
                // The next argument can begin at the end of this token
                // when a separator is missing. Replace the current slot.
                return Ok(argument_at(body, node, site.replacement.start, cancel)?
                    .filter(|(ty, _)| !ty.is_unresolved())
                    .map(|(ty, name)| Destination { ty, name }));
            }
            NodeRef::AssignStmt(statement) => {
                if statement.operator() != Some(AssignmentOp::Assign)
                    || !in_value(statement.value(), TokenKind::Eq)
                {
                    return Ok(None);
                }
                let (Some(body), Some(target)) = (body, statement.target()) else {
                    return Ok(None);
                };
                return assignment_type(body, target.body_span(), cancel);
            }
            NodeRef::FieldInit(field) => {
                if !in_value(field.value(), TokenKind::Colon) {
                    return Ok(None);
                }
                let (Some(body), Some(name)) = (body, field.name_text()) else {
                    return Ok(None);
                };
                let Some(literal) = site.enclosing[..index]
                    .iter()
                    .rev()
                    .find(|node| matches!(node, NodeRef::StructExpr(_)))
                else {
                    return Ok(None);
                };
                return Ok(
                    struct_fields::expected_value(body, *literal, &name, cancel)?.map(|ty| {
                        Destination {
                            ty,
                            name: Some(name),
                        }
                    }),
                );
            }
            // Only short-circuit operands are always bool. Prefix ! and
            // ordinary binary operators may be overloaded.
            NodeRef::BinaryExpr(binary)
                if matches!(binary.operator(), Some(BinaryOp::And | BinaryOp::Or)) =>
            {
                return Ok(Some(Destination::unnamed(Ty::builtin(BuiltinType::Bool))));
            }
            NodeRef::BindingCondition(_) => return Ok(None),
            NodeRef::IfExpr(branch) => {
                if value.is_some()
                    && (branch.then_branch().map(|then| then.body_span()) == value
                        || same_expression(branch.else_branch(), value))
                {
                    value = Some(node.body_span());
                    continue;
                }
                return Ok(Destination::condition(branch.condition(), value));
            }
            NodeRef::WhileExpr(branch) => {
                return Ok(Destination::condition(branch.condition(), value));
            }
            NodeRef::MatchArm(arm) => {
                if in_value(arm.expr(), TokenKind::FatArrow) {
                    value = Some(node.body_span());
                    continue;
                }
                return Ok(in_value(arm.guard(), TokenKind::IfKw)
                    .then(|| Destination::unnamed(Ty::builtin(BuiltinType::Bool))));
            }
            NodeRef::MatchExpr(branch) => {
                if value.is_none() || same_expression(branch.scrutinee(), value) {
                    return Ok(None);
                }
                value = Some(node.body_span());
                continue;
            }
            NodeRef::ReturnExpr(expression) if same_expression(expression.expr(), value) => {
                returning = true;
                continue;
            }
            NodeRef::BlockExpr(block) => {
                let tail = block.tail_expr();
                // A completed block-like tail becomes a statement once the
                // user starts the next one. The grammar already checked that
                // this position accepts a new statement without a semicolon.
                let at_tail = if value.is_some() {
                    same_expression(tail, value)
                } else {
                    matches!(
                        site.kind,
                        SiteKind::Names(NameRole::Statement | NameRole::AfterIf)
                    ) && matches!(
                        site.following,
                        None | Some(TokenKind::RBrace | TokenKind::Eof)
                    ) && tail.is_none_or(|expr| {
                        previous == Some(TokenKind::RBrace)
                            && expr.body_span().end <= site.replacement.start
                    })
                };
                if !at_tail {
                    return Ok(None);
                }
                value = Some(node.body_span());
                continue;
            }
            NodeRef::FnDef(function) => function
                .body()
                .filter(|block| returning || Some(block.body_span()) == value)
                .and_then(|_| function.return_type())
                .map(|ty| ty.body_span()),
            NodeRef::MethodDef(function) => function
                .body()
                .filter(|block| returning || Some(block.body_span()) == value)
                .and_then(|_| function.return_type())
                .map(|ty| ty.body_span()),
            NodeRef::BindingStmt(_) | NodeRef::ConstDef(_) | NodeRef::StaticDef(_) => {
                return Ok(None);
            }
            _ if node.expression().is_some() => return Ok(None),
            _ => continue,
        };
        return annotation_type(module, body, annotation, cancel);
    }
    Ok(None)
}

fn assignment_type(
    body: &FileQueries<'_>,
    target: Span,
    cancel: &CancellationToken,
) -> Result<Option<Destination>, AnalysisError> {
    let Some(owner) = body.body_owner() else {
        return Ok(None);
    };
    let facts = body.facts();
    for (id, range) in facts.lowered.module.nodes.body_place_sites(owner) {
        cancel.check()?;
        if range == target {
            let table = facts.typed.type_table();
            return Ok(table
                .place_type(id)
                .filter(|ty| !ty.is_unresolved())
                .map(|ty| Destination {
                    ty,
                    name: table
                        .place_field(id)
                        .and_then(|field| field.name())
                        .map(str::to_owned),
                }));
        }
    }
    Ok(None)
}

fn same_expression(expression: Option<ExprView<'_>>, value: Option<Span>) -> bool {
    expression.map(|expression| expression.body_span()) == value
}

/// An application on a qualifier (e.g. `Box<T>::make`) belongs to receiver
/// lookup, not the edited function or constructor value.
pub(super) fn path_arguments<'a>(site: &CompletionSite<'a>) -> Option<Ast<'a, GenericArgList>> {
    let NodeRef::PathExpr(path) = site
        .enclosing
        .iter()
        .rev()
        .copied()
        .find(|node| node.expression().is_some())?
    else {
        return None;
    };
    path.generic_args().filter(|_| path.name().is_none())
}

pub(super) fn explicit_arguments(
    module: ModuleView<'_>,
    site: &CompletionSite<'_>,
    body: Option<&FileQueries<'_>>,
    cancel: &CancellationToken,
) -> Result<Option<Vec<Ty>>, AnalysisError> {
    let Some(list) = path_arguments(site) else {
        return Ok(None);
    };
    let mut types = Vec::new();
    for arg in list.args() {
        cancel.check()?;
        // An unresolved partial function name may have no checked application.
        // Scalar spellings other than String are reserved by type lookup.
        let scalar = match arg.view() {
            TypeView::Named(path) => {
                let mut parts = path.segments();
                parts
                    .next()
                    .filter(|_| parts.next().is_none())
                    .and_then(|token| builtin_type(token.source_text()))
                    .filter(|ty| *ty != BuiltinType::String)
            }
            _ => None,
        };
        let ty = if let Some(scalar) = scalar {
            Ty::builtin(scalar)
        } else if let Some(checked) = annotation_type(module, body, Some(arg.body_span()), cancel)?
        {
            checked.ty
        } else {
            return Ok(Some(Vec::new()));
        };
        types.push(ty);
    }
    if types.len() != list.data().arguments.entries.len() {
        types.clear();
    }
    Ok(Some(types))
}

pub(super) fn annotation_type(
    module: ModuleView<'_>,
    body: Option<&FileQueries<'_>>,
    annotation: Option<Span>,
    cancel: &CancellationToken,
) -> Result<Option<Destination>, AnalysisError> {
    let Some(annotation) = annotation else {
        return Ok(None);
    };
    let facts: &dyn TypeReferenceFacts = if let Some(body) = body {
        body.facts().typed.type_table()
    } else {
        module.signatures(cancel)?.signature_facts()
    };
    let nodes = &module.lowered().module.nodes;
    let local = body
        .and_then(FileQueries::body_owner)
        .into_iter()
        .flat_map(|owner| nodes.body_type_ref_sites(owner));
    let header = nodes
        .type_ref_sites()
        .take_while(|(id, _)| id.owner() == HirOwner::Declaration);
    for (id, range) in local.chain(header) {
        cancel.check()?;
        if range == annotation
            && let Some(reference) = facts.type_ref(id)
            && !reference.ty.is_unresolved()
        {
            return Ok(Some(Destination::unnamed(reference.ty.clone())));
        }
    }
    Ok(None)
}
