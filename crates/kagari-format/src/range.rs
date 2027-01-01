//! Selection of complete syntax siblings using their physical byte spans.

pub(crate) mod recovery;

use crate::{
    comments::{Attachment, Comments, is_comment},
    syntax::declaration_child,
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    span::Span,
};
use kagari_syntax::{
    ast::visit::{ElementRef, NodeRef},
    kind::SyntaxKind,
};

pub(crate) struct Fragment<'a> {
    pub owner: NodeRef<'a>,
    pub span: Span,
    pub elements: Vec<ElementRef<'a>>,
}

impl Fragment<'_> {
    pub(crate) fn accepts_trigger(
        &self,
        kind: SyntaxKind,
        trigger: Span,
        cancel: &CancellationToken,
    ) -> Result<bool, Cancelled> {
        let [ElementRef::Node(unit)] = self.elements.as_slice() else {
            return Ok(false);
        };
        // Do not climb from an array separator, interpolation hole, comment
        // or inner brace to an enclosing statement that continues past it.
        if unit
            .last_token()
            .is_none_or(|last| last.kind() != kind || last.span() != trigger)
            || !within_typing_budget(unit.text())
        {
            return Ok(false);
        }
        for token in unit.tokens() {
            cancel.check()?;
            if is_comment(token.kind())
                || matches!(
                    token.kind(),
                    SyntaxKind::String
                        | SyntaxKind::ByteString
                        | SyntaxKind::FormatStart
                        | SyntaxKind::Char
                        | SyntaxKind::ByteChar
                )
            {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

// A compact input may expand into many lines under a narrow layout. Limit
// both sides so a closing brace never reflows a long declaration on type.
pub(crate) fn within_typing_budget(text: &str) -> bool {
    text.len() <= 1024 && text.lines().count() <= 8
}

pub(crate) fn find<'a>(
    owner: NodeRef<'a>,
    selection: Span,
    comments: &Comments,
    cancel: &CancellationToken,
) -> Result<Option<Fragment<'a>>, Cancelled> {
    cancel.check()?;
    // An interpolated string is rendered as a single verbatim literal.
    if matches!(owner, NodeRef::InterpolatedString(_)) {
        return Ok(None);
    }
    let elements = owner.elements();
    for element in &elements {
        cancel.check()?;
        if let ElementRef::Node(child) = *element
            && covers(child.body_span(), selection)
            && let Some(fragment) = find(child, selection, comments, cancel)?
        {
            return Ok(Some(fragment));
        }
    }
    if !matches!(
        owner,
        NodeRef::ModuleBody(_)
            | NodeRef::BlockExpr(_)
            | NodeRef::TraitDef(_)
            | NodeRef::ImplBlock(_)
    ) {
        return Ok(None);
    }
    let parts = collect_parts(owner, elements, comments, cancel)?;
    let Some((first, last)) = selected_bounds(selection, &parts) else {
        return Ok(None);
    };
    Ok(Some(fragment(owner, &parts[first..=last])))
}

fn covers(outer: Span, inner: Span) -> bool {
    outer.start <= inner.start && inner.end <= outer.end && inner.start < outer.end
}

fn intersects(part: Span, selection: Span) -> bool {
    if selection.start == selection.end {
        covers(part, selection)
    } else {
        part.start < selection.end && selection.start < part.end
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PartKind {
    Unit,
    Comment(Attachment),
    Other,
}

struct Part<'a> {
    element: ElementRef<'a>,
    span: Span,
    kind: PartKind,
}

impl<'a> Part<'a> {
    fn new(owner: NodeRef<'_>, element: ElementRef<'a>, comments: &Comments) -> Option<Self> {
        let (span, kind) = match element {
            ElementRef::Node(child) => (
                child.body_span(),
                if declaration_child(owner, child) || matches!(owner, NodeRef::BlockExpr(_)) {
                    PartKind::Unit
                } else {
                    PartKind::Other
                },
            ),
            ElementRef::Operator(operator) => (
                Span::new(
                    operator.first_token().span().start,
                    operator.last_token().span().end,
                ),
                PartKind::Other,
            ),
            ElementRef::Token(token)
                if matches!(token.kind(), SyntaxKind::Whitespace | SyntaxKind::Eof) =>
            {
                return None;
            }
            ElementRef::Token(token) if is_comment(token.kind()) => (
                token.span(),
                PartKind::Comment(comments.attachment(&token)?),
            ),
            ElementRef::Token(token) => (token.span(), PartKind::Other),
            ElementRef::Missing { at } => (Span::new(at as usize, at as usize), PartKind::Other),
        };
        Some(Self {
            element,
            span,
            kind,
        })
    }
}

fn collect_parts<'a>(
    owner: NodeRef<'a>,
    elements: Vec<ElementRef<'a>>,
    comments: &Comments,
    cancel: &CancellationToken,
) -> Result<Vec<Part<'a>>, Cancelled> {
    let mut parts = Vec::new();
    for element in elements {
        cancel.check()?;
        if let Some(part) = Part::new(owner, element, comments) {
            parts.push(part);
        }
    }
    Ok(parts)
}

fn selected_bounds(selection: Span, parts: &[Part<'_>]) -> Option<(usize, usize)> {
    let mut first = parts
        .iter()
        .position(|part| intersects(part.span, selection))?;
    let mut last = parts
        .iter()
        .rposition(|part| intersects(part.span, selection))?;
    let is_content = |part: &Part<'_>| !matches!(part.kind, PartKind::Comment(_));
    // A selected comment can extend the edit to the sibling it is attached to.
    if parts[first].kind == PartKind::Comment(Attachment::Trailing) {
        first = parts[..first].iter().rposition(is_content)?;
    }
    if parts[last].kind == PartKind::Comment(Attachment::Leading)
        && let Some(next) = parts[last + 1..].iter().position(is_content)
    {
        last += 1 + next;
    }
    let siblings = &parts[first..=last];
    if siblings.iter().any(|part| part.kind == PartKind::Other)
        || !siblings.iter().any(|part| part.kind == PartKind::Unit)
    {
        return None;
    }
    Some((first, last))
}

fn fragment<'a>(owner: NodeRef<'a>, siblings: &[Part<'a>]) -> Fragment<'a> {
    Fragment {
        owner,
        span: Span::new(
            siblings.first().expect("selected sibling").span.start,
            siblings.last().expect("selected sibling").span.end,
        ),
        elements: siblings.iter().map(|part| part.element).collect(),
    }
}
