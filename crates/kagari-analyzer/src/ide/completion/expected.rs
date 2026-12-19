//! Checked destination types for contextual completion ranking.

use super::context::{CompletionSite, NameRole, SiteKind};
use crate::{file::FileQueries, ide::signature::argument_type_at};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_sema::{
    analysis::error::AnalysisError, db::ModuleView, typeck::table::TypeReferenceFacts,
};
use kagari_syntax::{
    ast::{
        borrow::AstNode,
        views::ExprView,
        visit::{ElementRef, NodeRef},
    },
    token::TokenKind,
};
use kagari_types::{names::NameNamespace, ty::Ty};

#[cfg(test)]
mod tests;

pub(super) fn at(
    module: ModuleView<'_>,
    site: &CompletionSite<'_>,
    body: Option<&FileQueries<'_>>,
    cancel: &CancellationToken,
) -> Result<Option<Ty>, AnalysisError> {
    if !matches!(
        site.kind,
        SiteKind::Names(NameRole::Expression | NameRole::Statement)
            | SiteKind::Member(_)
            | SiteKind::Path {
                namespace: Some(NameNamespace::Value),
                import: false,
                ..
            }
    ) {
        return Ok(None);
    }
    let offset = site.replacement.start + site.prefix.len();
    let mut value = None;
    for (index, &node) in site.enclosing.iter().enumerate().rev() {
        cancel.check()?;
        let annotation = match node {
            NodeRef::PathExpr(_)
            | NodeRef::FieldExpr(_)
            | NodeRef::ParenExpr(_)
            | NodeRef::Literal(_) => {
                value = Some(node.body_span());
                continue;
            }
            NodeRef::BindingStmt(binding)
                if in_initializer(node, binding.initializer(), value, offset) =>
            {
                binding.ty().map(|ty| ty.body_span())
            }
            NodeRef::ConstDef(item) if in_initializer(node, item.initializer(), value, offset) => {
                item.ty().map(|ty| ty.body_span())
            }
            NodeRef::StaticDef(item) if in_initializer(node, item.initializer(), value, offset) => {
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
                return Ok(
                    argument_type_at(body, node, offset, cancel)?.filter(|ty| !ty.is_unresolved())
                );
            }
            NodeRef::ReturnExpr(expression) if same_expression(expression.expr(), value) => {
                return annotation_type(
                    module,
                    body,
                    return_annotation(&site.enclosing[..index]),
                    cancel,
                );
            }
            NodeRef::BlockExpr(block)
                if value.is_some() && same_expression(block.tail_expr(), value) =>
            {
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
            NodeRef::BindingStmt(_)
            | NodeRef::ConstDef(_)
            | NodeRef::StaticDef(_)
            | NodeRef::FieldInit(_)
            | NodeRef::AssignStmt(_) => return Ok(None),
            _ if node.expression().is_some() => return Ok(None),
            _ => continue,
        };
        return annotation_type(module, body, annotation, cancel);
    }
    Ok(None)
}

fn in_initializer(
    node: NodeRef<'_>,
    initializer: Option<ExprView<'_>>,
    value: Option<Span>,
    offset: usize,
) -> bool {
    if !same_expression(initializer, value) {
        return false;
    }
    if initializer.is_some() {
        return true;
    }
    // HIR represents an absent initializer with a positionless missing expression.
    // The typed statement still owns its written equals and its declared type.
    node.elements().into_iter().any(|element| match element {
        ElementRef::Token(token) => {
            token.lexical_kind() == TokenKind::Eq && token.span().end <= offset
        }
        _ => false,
    })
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
) -> Result<Option<Ty>, AnalysisError> {
    let Some(annotation) = annotation else {
        return Ok(None);
    };
    let facts: &dyn TypeReferenceFacts = if let Some(body) = body {
        body.facts().typed.type_table()
    } else {
        module.signatures(cancel)?.signature_facts()
    };
    for (id, range) in module.lowered().module.nodes.type_ref_sites() {
        cancel.check()?;
        if range == annotation
            && let Some(reference) = facts.type_ref(id)
            && !reference.ty.is_unresolved()
        {
            return Ok(Some(reference.ty.clone()));
        }
    }
    Ok(None)
}
