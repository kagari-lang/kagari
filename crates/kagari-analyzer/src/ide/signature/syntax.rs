use crate::ide::cursor::{first_at_or_after, previous_token};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    span::Span,
};
use kagari_syntax::ast::{
    expr::PathExpr,
    misc::GenericArgument,
    module::ModuleSyntax,
    views::{ExprView, TypeView},
    visit::NodeRef,
};
use kagari_types::names::NameNamespace;

#[derive(Clone, Copy)]
pub(super) struct ActiveCall {
    pub(super) span: Span,
    pub(super) parameter: usize,
}

pub(super) enum ActiveList {
    Call(ActiveCall),
    Generic(ActiveGeneric),
}

pub(super) struct ActiveGeneric {
    pub(super) name: Span,
    pub(super) namespace: NameNamespace,
    pub(super) span: Span,
    pub(super) parameter: usize,
}

pub(super) fn active_list(
    syntax: &ModuleSyntax,
    offset: usize,
    cancel: &CancellationToken,
) -> Result<Option<ActiveList>, Cancelled> {
    // The previous token still belongs to the list when trailing trivia
    // extends beyond every recovered ancestor's syntax span.
    let body = NodeRef::ModuleBody(syntax.body());
    let Some((_, token)) = previous_token(body, first_at_or_after(body, offset), cancel)? else {
        return Ok(None);
    };
    let anchor = token.span().start;
    let mut selected = None;
    let mut parent = body;
    body.visit(&mut |node| {
        let span = node.body_span();
        if cancel.check().is_err() || anchor < span.start || anchor >= span.end {
            return false;
        }
        // Only the chain containing this physical token survives pruning.
        // Each active child replaces its parent, even if it cannot offer help.
        if let NodeRef::GenericArgList(list) = node
            && let Some((_, parameter)) = list.argument_slot(offset)
        {
            selected = generic(parent, span, parameter);
            for entry in list.data().arguments.entries.iter().take(parameter + 1) {
                if cancel.check().is_err() {
                    return false;
                }
                if matches!(entry.element.as_ref(), Some(GenericArgument::Binding(_))) {
                    selected = None;
                    break;
                }
            }
        } else if let Some(call) = call_at(node, offset) {
            selected = Some(ActiveList::Call(call));
        }
        // The path heading `T::<A> { ... }` or `T<A>::[...]` names a
        // type, unlike a standalone `T::<A>` value or a collection element.
        let type_head = matches!(node, NodeRef::PathExpr(_))
            && matches!(parent, NodeRef::StructExpr(_) | NodeRef::CollectionExpr(_))
            && parent.body_span().start == span.start;
        if !type_head {
            parent = node;
        }
        true
    });
    cancel.check()?;
    Ok(selected)
}

fn generic(parent: NodeRef<'_>, list: Span, parameter: usize) -> Option<ActiveList> {
    let span = parent.body_span();
    let (name, namespace) = match parent {
        NodeRef::Type(node) => {
            let TypeView::Applied(applied) = node.view() else {
                return None;
            };
            (applied.path()?.terminal()?, NameNamespace::Type)
        }
        NodeRef::TraitRef(node) => (node.path()?.terminal()?, NameNamespace::Type),
        NodeRef::StructExpr(node) => (node.path()?.path()?.terminal()?, NameNamespace::Type),
        NodeRef::CollectionExpr(node) => (node.path()?.path()?.terminal()?, NameNamespace::Type),
        NodeRef::PathExpr(path) => {
            let PathExpr::Applied(applied) = path.data() else {
                return None;
            };
            let namespace = if applied.application_separator.is_some() && applied.member.is_none() {
                NameNamespace::Value
            } else {
                NameNamespace::Type
            };
            (path.path()?.terminal()?, namespace)
        }
        NodeRef::CallExpr(call) => {
            // Lowering erases grouping on the callee, not on the call site.
            let mut callee = call.callee()?;
            while let ExprView::ParenExpr(group) = callee {
                callee = group.expr()?;
            }
            let name = match callee {
                ExprView::PathExpr(path) => path.terminal()?,
                ExprView::FieldExpr(field) => field.name()?,
                _ => return None,
            };
            (name, NameNamespace::Value)
        }
        _ => return None,
    };
    // A type reference ends before any member or fields. A call owns both
    // argument lists and must match the whole checked expression.
    let span = match namespace {
        NameNamespace::Type => Span::new(span.start, list.end),
        NameNamespace::Value => span,
    };
    Some(ActiveList::Generic(ActiveGeneric {
        name: name.body_span(),
        namespace,
        span,
        parameter,
    }))
}

pub(super) fn call_at(node: NodeRef<'_>, offset: usize) -> Option<ActiveCall> {
    let NodeRef::CallExpr(call) = node else {
        return None;
    };
    let (_, parameter) = call.argument_slot(offset)?;
    Some(ActiveCall {
        span: call.body_span(),
        parameter,
    })
}
