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
        borrow::AstNode,
        expr::BinaryOp,
        stmt::AssignmentOp,
        views::{ConditionView, ExprView},
        visit::NodeRef,
    },
    token::TokenKind,
};
use kagari_types::{scalar::BuiltinType, ty::Ty};

#[cfg(test)]
mod tests;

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
    let offset = site.replacement.start + site.prefix.len();
    let previous = site.previous.map(|token| token.lexical_kind());
    let mut value = None;
    for (index, &node) in site.enclosing.iter().enumerate().rev() {
        cancel.check()?;
        // A missing expression has no HIR position. Its preceding separator still
        // identifies the destination even when the operator has its own node.
        let in_value = |expression, separator| {
            same_expression(expression, value) && (value.is_some() || previous == Some(separator))
        };
        let annotation = match node {
            NodeRef::PathExpr(_)
            | NodeRef::FieldExpr(_)
            | NodeRef::ParenExpr(_)
            | NodeRef::Literal(_) => {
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
            NodeRef::CallExpr(call) => {
                let Some(body) = body else {
                    return Ok(None);
                };
                if let Some(value) = value
                    && !call.args().any(|argument| argument.body_span() == value)
                {
                    return Ok(None);
                }
                return Ok(argument_at(body, node, offset, cancel)?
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
                return Ok(struct_fields::expected_value(
                    module,
                    body,
                    literal.body_span(),
                    &name,
                    cancel,
                )?
                .map(|ty| Destination {
                    ty,
                    name: Some(name),
                }));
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
                return annotation_type(
                    module,
                    body,
                    return_annotation(&site.enclosing[..index]),
                    cancel,
                );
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
                .filter(|block| Some(block.body_span()) == value)
                .and_then(|_| function.return_type())
                .map(|ty| ty.body_span()),
            NodeRef::MethodDef(function) => function
                .body()
                .filter(|block| Some(block.body_span()) == value)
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

fn return_annotation(enclosing: &[NodeRef<'_>]) -> Option<Span> {
    for &node in enclosing.iter().rev() {
        match node {
            NodeRef::ClosureExpr(_) | NodeRef::AsyncBlockExpr(_) => return None,
            NodeRef::FnDef(function) => return function.return_type().map(|ty| ty.body_span()),
            NodeRef::MethodDef(function) => return function.return_type().map(|ty| ty.body_span()),
            _ => {}
        }
    }
    None
}

fn annotation_type(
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
