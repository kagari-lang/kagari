//! Isolation of a complete physical root item before a recovered sibling.

use super::{Fragment, Part, PartKind, collect_parts, covers, fragment, selected_bounds};
use crate::comments::{Attachment, Comments, has_blank_line};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    span::Span,
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_syntax::{
    ast::{
        borrow::AstNode,
        module::ModuleSyntax,
        visit::{ElementRef, LexicalToken, NodeRef},
    },
    kind::SyntaxKind,
};

pub(crate) struct Recovery<'a> {
    pub item: NodeRef<'a>,
    item_index: usize,
    range: Span,
    left: Option<LexicalToken<'a>>,
    right: LexicalToken<'a>,
    next_kind: SyntaxKind,
}

pub(crate) fn find<'a>(
    root: NodeRef<'a>,
    selection: Span,
    comments: &Comments,
    diagnostics: &[Diagnostic],
    cancel: &CancellationToken,
) -> Result<Option<(Fragment<'a>, Recovery<'a>)>, Cancelled> {
    let parts = collect_parts(root, root.elements(), comments, cancel)?;
    let Some((first, last)) = selected_bounds(selection, &parts) else {
        return Ok(None);
    };
    let mut selected = parts[first..=last]
        .iter()
        .enumerate()
        .filter_map(|(relative, part)| item(part).map(|node| (first + relative, node)));
    let Some((index, item)) = selected.next() else {
        return Ok(None);
    };
    if selected.next().is_some() {
        return Ok(None);
    }
    let Some((next, right)) = parts[index + 1..]
        .iter()
        .find_map(self::item)
        .and_then(|item| Some((item, item.first_token()?)))
    else {
        return Ok(None);
    };
    let following = right.span().start;
    if selection.end > following || !diagnostics_follow(diagnostics, following, cancel)? {
        return Ok(None);
    }
    if !complete(item, cancel)? {
        return Ok(None);
    }

    let text = root.source().text();
    let mut start = index;
    while let Some(previous) = start.checked_sub(1) {
        if !leading_comment(&parts[previous])
            || has_blank_line(
                &text[parts[previous].span.end..parts[start].span.start],
                cancel,
            )?
        {
            break;
        }
        start = previous;
    }
    let mut end = index;
    while parts
        .get(end + 1)
        .is_some_and(|part| part.kind == PartKind::Comment(Attachment::Trailing))
    {
        cancel.check()?;
        end += 1;
    }
    if first < start || last > end {
        return Ok(None);
    }
    let fragment = fragment(root, &parts[start..=end]);
    let mut item_index = 0;
    let mut left = None;
    for prior in &parts[..index] {
        cancel.check()?;
        if let Some(item) = self::item(prior) {
            let Some(token) = item.last_token() else {
                return Ok(None);
            };
            item_index += 1;
            left = Some(token);
        }
    }
    if left.is_some_and(|token| token.span().end > fragment.span.start)
        || fragment.span.end > following
    {
        return Ok(None);
    }
    let proof = Recovery {
        item,
        item_index,
        range: fragment.span,
        left,
        right,
        next_kind: next.kind(),
    };
    Ok(Some((fragment, proof)))
}

impl Recovery<'_> {
    /// Rebind the selected item and its two lexical anchors in the final parse.
    /// The returned windows include the anchors and comments at either seam.
    pub(crate) fn rebind<'a>(
        &self,
        module: &'a ModuleSyntax,
        before: &[Diagnostic],
        after: &[Diagnostic],
        output_end: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<(NodeRef<'a>, [Span; 2])>, Cancelled> {
        let shift = |span| shifted(span, self.range.end, output_end);
        if !same_diagnostics(before, after, shift, cancel)? {
            return Ok(None);
        }
        let mut items = module.items().map(NodeRef::from);
        let mut previous = None;
        for _ in 0..self.item_index {
            cancel.check()?;
            previous = items.next();
        }
        let Some((item, next)) = items.next().zip(items.next()) else {
            return Ok(None);
        };
        if next.kind() != self.next_kind
            || !covers(Span::new(self.range.start, output_end), item.body_span())
        {
            return Ok(None);
        }
        let left = previous.and_then(NodeRef::last_token);
        let Some(right) = next.first_token() else {
            return Ok(None);
        };
        if self.left.map(anchor) != left.map(anchor)
            || shift(self.right.span()) != Some(right.span())
            || self.right.lexical_kind() != right.lexical_kind()
        {
            return Ok(None);
        }
        let start = self.left.map_or(0, |token| token.span().start);
        Ok(Some((
            item,
            [
                Span::new(start, self.right.span().end),
                Span::new(start, right.span().end),
            ],
        )))
    }
}

fn item<'a>(part: &Part<'a>) -> Option<NodeRef<'a>> {
    match part.element {
        ElementRef::Node(node) if part.kind == PartKind::Unit => Some(node),
        _ => None,
    }
}

fn leading_comment(part: &Part<'_>) -> bool {
    matches!(
        part.element,
        ElementRef::Token(token)
            if part.kind == PartKind::Comment(Attachment::Leading)
                && !token.text().starts_with("//!")
    )
}

fn complete(node: NodeRef<'_>, cancel: &CancellationToken) -> Result<bool, Cancelled> {
    cancel.check()?;
    if node.kind() == SyntaxKind::Error {
        return Ok(false);
    }
    for element in node.elements() {
        cancel.check()?;
        match element {
            ElementRef::Missing { .. } => return Ok(false),
            ElementRef::Node(child) if !complete(child, cancel)? => return Ok(false),
            _ => {}
        }
    }
    Ok(true)
}

fn diagnostics_follow(
    diagnostics: &[Diagnostic],
    following: usize,
    cancel: &CancellationToken,
) -> Result<bool, Cancelled> {
    for diagnostic in diagnostics {
        cancel.check()?;
        // A missing delimiter in the edited item can be reported on the first
        // token of its following sibling. Such a seam is ambiguous.
        if matches!(diagnostic.kind, DiagnosticKind::CompileLimitExceeded { .. })
            || diagnostic.span.is_none_or(|span| span.start <= following)
            || diagnostic
                .evidence
                .as_deref()
                .and_then(|evidence| evidence.local_site())
                .is_some_and(|span| span.start <= following)
        {
            return Ok(false);
        }
    }
    Ok(true)
}

fn same_diagnostics(
    before: &[Diagnostic],
    after: &[Diagnostic],
    shift: impl Fn(Span) -> Option<Span>,
    cancel: &CancellationToken,
) -> Result<bool, Cancelled> {
    if before.len() != after.len() {
        return Ok(false);
    }
    for (prior, next) in before.iter().zip(after) {
        cancel.check()?;
        if prior.kind != next.kind
            || prior.severity != next.severity
            || prior.span.and_then(&shift) != next.span
            || match (&prior.evidence, &next.evidence) {
                (None, None) => false,
                (Some(prior), Some(next)) => prior.map_site(&shift).as_ref() != Some(next.as_ref()),
                _ => true,
            }
        {
            return Ok(false);
        }
    }
    Ok(true)
}

fn shifted(span: Span, before_end: usize, after_end: usize) -> Option<Span> {
    Some(Span::new(
        after_end.checked_add(span.start.checked_sub(before_end)?)?,
        after_end.checked_add(span.end.checked_sub(before_end)?)?,
    ))
}

fn anchor(token: LexicalToken<'_>) -> (SyntaxKind, Span) {
    (token.kind(), token.span())
}
