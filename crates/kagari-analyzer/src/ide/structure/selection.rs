use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    span::Span,
};
use kagari_syntax::{ast::visit::NodeRef, parser::Parse};

pub(super) fn collect(
    parsed: &Parse,
    offsets: &[usize],
    cancel: &CancellationToken,
) -> Result<Vec<Vec<Span>>, Cancelled> {
    let module = parsed.module();
    let root = module.full_span();
    let text = parsed.source().text();
    let mut chains = vec![Vec::new(); offsets.len()];
    let mut cursors = Vec::new();
    for (index, &offset) in offsets.iter().enumerate() {
        cancel.check()?;
        if text.is_char_boundary(offset) {
            chains[index].push(root);
            if offset < root.end {
                cursors.push((offset, index));
            }
        }
    }
    cursors.sort_unstable();
    let anchors = token_anchors(parsed, cursors, cancel)?;
    if !anchors.is_empty() {
        NodeRef::from(module.body()).visit(&mut |node| {
            if cancel.check().is_err() {
                return false;
            }
            if matches!(node, NodeRef::ModuleBody(body) if body.data().open.is_none()) {
                return true;
            }
            let span = node.body_span();
            // Lexical token starts and ends are both monotone in cursor order.
            // Visit only branches that can contain an entire requested token.
            let start = anchors.partition_point(|(token, _)| token.start < span.start);
            let end = anchors.partition_point(|(token, _)| token.end <= span.end);
            if start >= end {
                return false;
            }
            for &(_, index) in &anchors[start..end] {
                if cancel.check().is_err() {
                    return false;
                }
                push_inner(&mut chains[index], span);
            }
            true
        });
    }
    for (token, index) in anchors {
        cancel.check()?;
        push_inner(&mut chains[index], token);
    }
    for chain in &mut chains {
        cancel.check()?;
        chain.reverse();
    }
    Ok(chains)
}

fn token_anchors(
    parsed: &Parse,
    cursors: Vec<(usize, usize)>,
    cancel: &CancellationToken,
) -> Result<Vec<(Span, usize)>, Cancelled> {
    let mut tokens = parsed.tokens().map(|token| token.span()).peekable();
    let mut anchors = Vec::with_capacity(cursors.len());
    for (offset, index) in cursors {
        cancel.check()?;
        while tokens.peek().is_some_and(|span| span.end <= offset) {
            cancel.check()?;
            tokens.next();
        }
        if let Some(&span) = tokens.peek().filter(|span| span.start <= offset) {
            anchors.push((span, index));
        }
    }
    Ok(anchors)
}

fn push_inner(chain: &mut Vec<Span>, inner: Span) {
    if chain.last().is_some_and(|outer| {
        *outer != inner && outer.start <= inner.start && inner.end <= outer.end
    }) {
        chain.push(inner);
    }
}
