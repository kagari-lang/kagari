//! One layout group for the typed receiver and its ordered postfix segments.

use super::{Context, Piece, PieceKind, comment_doc, node, pieces, prepare_list, sequence};
use crate::{
    comments::{Attachment, Comments},
    layout::Doc,
};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_syntax::{
    ast::{
        borrow::AstNode,
        visit::{ElementRef, NodeRef},
    },
    kind::SyntaxKind,
};

pub(super) fn chain<'a>(
    root: NodeRef<'a>,
    comments: &Comments,
    cancel: &CancellationToken,
) -> Result<Option<Piece<'a>>, Cancelled> {
    let mut receiver = root;
    let mut layers = Vec::new();
    let mut segments = 0;
    while let Some((operand, starts_segment)) = operand(receiver) {
        cancel.check()?;
        if layers.is_empty() && !starts_segment && operand_is_atomic(operand) {
            return Ok(None);
        }
        layers.push((receiver, operand, starts_segment));
        segments += usize::from(starts_segment);
        receiver = operand;
    }
    if layers.is_empty() {
        return Ok(None);
    }
    let Some(base) = node(receiver, comments, cancel)? else {
        return Ok(None);
    };
    let source = root.source().text();
    let mut head = vec![base.doc];
    let mut continuation = Vec::new();
    for (layer, receiver, starts_segment) in layers.into_iter().rev() {
        let direct = layer.elements();
        let Some(receiver_index) = direct.iter().position(|element| {
            matches!(element, ElementRef::Node(child) if child.body_span() == receiver.body_span())
        }) else {
            return Ok(None);
        };
        let mut tail = pieces(layer, &direct[receiver_index + 1..], comments, cancel)?;
        prepare_list(layer, &direct, &mut tail);
        let trailing = tail
            .iter()
            .take_while(|piece| piece.kind == PieceKind::Comment(Attachment::Trailing))
            .count();
        if trailing != 0 {
            let target = if continuation.is_empty() {
                &mut head
            } else {
                &mut continuation
            };
            for piece in &tail[..trailing] {
                if piece.first.kind() == SyntaxKind::BlockComment {
                    target.push(Doc::text(" "));
                }
                target.push(comment_doc(piece.first, Attachment::Trailing));
            }
        }
        if starts_segment && segments > 1 {
            continuation.push(Doc::soft(""));
        } else if tail.get(trailing).is_some_and(|piece| {
            matches!(
                piece.kind,
                PieceKind::Comment(Attachment::Leading | Attachment::Dangling)
            )
        }) {
            let target = if continuation.is_empty() {
                &mut head
            } else {
                &mut continuation
            };
            target.push(Doc::hard());
        }
        let target = if continuation.is_empty() {
            &mut head
        } else {
            &mut continuation
        };
        target.push(sequence(
            &mut tail[trailing..],
            Context::of(layer),
            source,
            comments,
            true,
            cancel,
        )?);
    }
    head.push(Doc::Concat(continuation).indent());
    Ok(Some(Piece {
        doc: Doc::Concat(head).group(cancel)?,
        first: base.first,
        last: root.last_token().expect("postfix chain has tokens"),
        kind: PieceKind::Node(Context::of(root)),
    }))
}

fn operand(node: NodeRef<'_>) -> Option<(NodeRef<'_>, bool)> {
    let (expression, starts_segment) = match node {
        NodeRef::FieldExpr(node) => (node.receiver()?, true),
        NodeRef::AwaitExpr(node) => (node.expr()?, true),
        NodeRef::PropagateExpr(node) => (node.expr()?, false),
        NodeRef::CallExpr(node) => (node.callee()?, false),
        _ => return None,
    };
    Some((expression.into(), starts_segment))
}

fn operand_is_atomic(node: NodeRef<'_>) -> bool {
    !matches!(
        node,
        NodeRef::FieldExpr(_)
            | NodeRef::AwaitExpr(_)
            | NodeRef::PropagateExpr(_)
            | NodeRef::CallExpr(_)
    )
}
