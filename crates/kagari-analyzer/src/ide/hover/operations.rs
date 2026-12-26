//! Match the parser's direct operator site before reading the owning expression.

use super::{HoverInfo, markdown};
use crate::{
    file::SelectedBody,
    ide::{
        cursor::async_context,
        visibility::{hidden_types, redacted},
    },
    snapshot::SnapshotQueries,
};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_hir::hir::expr::ExprKind;
use kagari_sema::{
    analysis::error::AnalysisError,
    callable::AppliedCallSignature,
    db::ModuleView,
    typeck::table::{
        CallTarget,
        propagation::{Propagation, ResolvedPropagation},
    },
};
use kagari_syntax::{
    ast::{
        module::ModuleSyntax,
        visit::{ElementRef, NodeRef},
    },
    token::TokenKind,
};
use kagari_types::ty::Ty;

pub(super) fn at(
    queries: &SnapshotQueries<'_>,
    module: ModuleView<'_>,
    syntax: &ModuleSyntax,
    focus: Span,
    cancel: &CancellationToken,
) -> Result<Option<HoverInfo>, AnalysisError> {
    let mut enclosing = Vec::new();
    syntax.visit_owned(&mut |node| {
        let span = node.body_span();
        if cancel.check().is_err() || focus.start < span.start || span.end < focus.end {
            return false;
        }
        enclosing.push(node);
        true
    });
    cancel.check()?;
    let Some((site, range)) = enclosing
        .iter()
        .rev()
        .find_map(|&node| operator_span(node, focus).map(|range| (node.body_span(), range)))
    else {
        return Ok(None);
    };
    let Some(body) = SelectedBody::at(module, range.start, cancel)? else {
        return Ok(None);
    };
    let file = body.queries(cancel);
    let Some(owner) = file.body_owner() else {
        return Ok(None);
    };
    let facts = file.facts();
    let table = facts.typed.type_table();
    let hir = &facts.lowered.module;
    let display_for = |types: &[Ty]| {
        hidden_types(module, types, cancel)
            .map(|hidden| move |ty: &Ty| facts.declarations.display_type(&redacted(ty, &hidden)))
    };
    for (id, span) in hir.nodes.body_expression_sites(owner) {
        cancel.check()?;
        if span != site {
            continue;
        }
        let Some(result) = table.expr_type(id).filter(|ty| !ty.is_unresolved()) else {
            continue;
        };
        let mut declaration = None;
        let mut types = vec![result.clone()];
        let (label, docs) = match hir.expr(id).kind {
            ExprKind::Propagate { expr } => {
                let (Some(input), Some(route)) = (table.expr_type(expr), table.propagation(id))
                else {
                    continue;
                };
                types.extend([input.clone(), route.return_type.clone()]);
                let Some(info) = propagation(&route, &input, &result, display_for(&types)?) else {
                    continue;
                };
                info
            }
            ExprKind::Await { expr } => {
                let Some(input) = table.expr_type(expr) else {
                    continue;
                };
                // Recovery can preserve an output even in a synchronous closure.
                if !async_context(&enclosing, &file)
                    || facts.declarations.await_output(&input).is_none()
                {
                    return Ok(None);
                }
                types.push(input.clone());
                let display = display_for(&types)?;
                (
                    format!("{}.await -> {}", display(&input), display(&result)),
                    "Suspends only if the awaited value is still pending.".to_owned(),
                )
            }
            ExprKind::Binary { .. } | ExprKind::Prefix { .. } | ExprKind::Index { .. } => {
                let op = &syntax.source().text()[range.start..range.end];
                let Some(call) = table.call_resolution(id) else {
                    continue;
                };
                let (CallTarget::TraitMethod { method, interface }, Some(signature)) =
                    (call.target, call.signature)
                else {
                    continue;
                };
                let Some(method) = facts.aggregates.trait_method(&method) else {
                    continue;
                };
                let interface = Ty::interface(interface);
                types.extend(signature.params.iter().cloned());
                types.extend([signature.return_type.clone(), interface.clone()]);
                let Some(label) = overload(
                    &method.name,
                    &signature,
                    &interface,
                    op,
                    &result,
                    display_for(&types)?,
                ) else {
                    continue;
                };
                declaration = method.declaration.source_location();
                let docs = queries
                    .declaration_markdown(method.id.module(), method.declaration.origin, cancel)?
                    .unwrap_or_default();
                (label, docs)
            }
            _ => continue,
        };
        cancel.check()?;
        return Ok(Some(HoverInfo {
            range,
            markdown: markdown(Some(&label), None, &docs),
            declaration,
            types,
        }));
    }
    Ok(None)
}

fn propagation(
    route: &ResolvedPropagation,
    input: &Ty,
    result: &Ty,
    display: impl Fn(&Ty) -> String,
) -> Option<(String, String)> {
    let success = route.success_variant.name()?;
    let failure = route.failure_variant.name()?;
    let (branch, conversion) = match &route.route {
        Propagation::Protocol(_) => ("Call `Try::branch`. ", " via `FromResidual::from_residual`"),
        Propagation::MakeErr {
            conversion: Some(_),
        } => ("", " after `From::from` converts the error"),
        _ => ("", ""),
    };
    let label = format!("{}? -> {}", display(input), display(result));
    let docs = format!(
        "{branch}`{success}` yields the value. `{failure}` returns `{}` early{conversion}.",
        display(&route.return_type)
    );
    Some((label, docs))
}

fn overload(
    method: &str,
    signature: &AppliedCallSignature,
    interface: &Ty,
    op: &str,
    result: &Ty,
    display: impl Fn(&Ty) -> String,
) -> Option<String> {
    let (receiver, args) = signature.params.split_first()?;
    let mut label = format!(
        "<{} as {}>::{}({}) -> {}",
        display(receiver),
        display(interface),
        method,
        args.iter().map(&display).collect::<Vec<_>>().join(", "),
        display(&signature.return_type)
    );
    // Ordering methods return a comparison value. The operator yields bool.
    if &signature.return_type != result {
        label.push_str(&format!("\n{op} -> {}", display(result)));
    }
    Some(label)
}

fn operator_span(node: NodeRef<'_>, focus: Span) -> Option<Span> {
    if !matches!(
        node,
        NodeRef::PrefixExpr(_)
            | NodeRef::BinaryExpr(_)
            | NodeRef::IndexExpr(_)
            | NodeRef::AwaitExpr(_)
            | NodeRef::PropagateExpr(_)
    ) {
        return None;
    }
    node.elements().into_iter().find_map(|element| {
        let range = match element {
            // A shift covers both physical angle tokens.
            ElementRef::Operator(op) => {
                Span::new(op.first_token().span().start, op.last_token().span().end)
            }
            ElementRef::Token(token)
                if matches!(
                    token.lexical_kind(),
                    TokenKind::Question
                        | TokenKind::AwaitKw
                        | TokenKind::Dot
                        | TokenKind::LBracket
                        | TokenKind::RBracket
                ) =>
            {
                token.span()
            }
            _ => return None,
        };
        (range.start <= focus.start && focus.end <= range.end).then_some(range)
    })
}
