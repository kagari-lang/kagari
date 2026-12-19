use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    span::Span,
};
use kagari_syntax::{
    ast::{
        module::ModuleSyntax,
        site::Required,
        visit::{ElementRef, NodeRef},
    },
    token::TokenKind,
};

#[derive(Clone, Copy)]
pub(super) struct ActiveCall {
    pub(super) span: Span,
    pub(super) parameter: usize,
}

pub(super) fn active_call(
    syntax: &ModuleSyntax,
    offset: usize,
    cancel: &CancellationToken,
) -> Result<Option<ActiveCall>, Cancelled> {
    let mut selected = None;
    syntax.visit_owned(&mut |node| {
        if cancel.check().is_err() || node.body_span().start > offset {
            return false;
        }
        if let Some((open, call)) = call_at(node, offset, cancel)
            && selected.is_none_or(|(previous, _)| open > previous)
        {
            selected = Some((open, call));
        }
        true
    });
    cancel.check()?;
    Ok(selected.map(|(_, call)| call))
}

pub(super) fn call_at(
    node: NodeRef<'_>,
    offset: usize,
    cancel: &CancellationToken,
) -> Option<(usize, ActiveCall)> {
    let NodeRef::CallExpr(call) = node else {
        return None;
    };
    call.data().open.as_ref()?;
    let span = call.body_span();
    let end = match call.data().close {
        Required::Present(_) => span.end,
        Required::Missing { at } => at as usize,
    };
    if offset > end {
        return None;
    }

    // Direct call tokens exclude every nested argument's tokens, including
    // generic type arguments, closure parameters, and struct fields.
    let mut open = None;
    let mut parameter = 0;
    for element in node.elements() {
        cancel.check().ok()?;
        let ElementRef::Token(token) = element else {
            continue;
        };
        let span = token.span();
        match token.lexical_kind() {
            TokenKind::LParen if open.is_none() => {
                if offset < span.end {
                    return None;
                }
                open = Some(span.end);
            }
            TokenKind::RParen if call.data().close.as_ref().is_some() && span.end == end => {
                if offset > span.start {
                    return None;
                }
            }
            TokenKind::Comma if open.is_some() && span.end <= offset => parameter += 1,
            _ => {}
        }
    }
    Some((open?, ActiveCall { span, parameter }))
}
