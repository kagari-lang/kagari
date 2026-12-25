use crate::ide::cursor::{first_at_or_after, previous_token};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    span::Span,
};
use kagari_syntax::ast::{module::ModuleSyntax, visit::NodeRef};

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
    // The previous token still belongs to the enclosing call when trailing
    // trivia extends beyond every recovered ancestor's syntax span.
    let body = NodeRef::ModuleBody(syntax.body());
    let Some((_, token)) = previous_token(body, first_at_or_after(body, offset), cancel)? else {
        return Ok(None);
    };
    let anchor = token.span().start;
    let mut selected = None;
    body.visit(&mut |node| {
        let span = node.body_span();
        if cancel.check().is_err() || anchor < span.start || anchor >= span.end {
            return false;
        }
        if let Some((open, call)) = call_at(node, offset)
            && selected.is_none_or(|(previous, _)| open > previous)
        {
            selected = Some((open, call));
        }
        true
    });
    cancel.check()?;
    Ok(selected.map(|(_, call)| call))
}

pub(super) fn call_at(node: NodeRef<'_>, offset: usize) -> Option<(usize, ActiveCall)> {
    let NodeRef::CallExpr(call) = node else {
        return None;
    };
    let (interior, parameter) = call.argument_slot(offset)?;
    let span = call.body_span();
    Some((interior.start, ActiveCall { span, parameter }))
}
