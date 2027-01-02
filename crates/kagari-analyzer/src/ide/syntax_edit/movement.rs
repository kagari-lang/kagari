use super::{Direction, Edit};
use crate::ide::symbols::declaration_range;
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    span::Span,
};
use kagari_source::source::SourceFile;
use kagari_syntax::{
    ast::{
        item::FunctionBody,
        misc::VariantPayload,
        visit::{ElementRef, NodeRef},
    },
    kind::SyntaxKind,
    parser::{ParseOptions, parse},
};

pub(super) fn plan(
    input: &SourceFile,
    selection: Span,
    direction: Direction,
    cancel: &CancellationToken,
) -> Result<Option<Edit>, Cancelled> {
    let parsed = parse(input, ParseOptions::default(), cancel)?;
    let module = parsed.module();
    let text = input.text();
    let Some((left, right)) = neighbors(module.body().into(), text, selection, direction, cancel)?
    else {
        return Ok(None);
    };
    if !movable(left) || !movable(right) {
        return Ok(None);
    }
    let variants = matches!(left, NodeRef::Variant(_));
    let mut a = extent(text, left);
    let b = extent(text, right);
    let Some(gap) = text.get(a.end..b.start) else {
        return Ok(None);
    };
    // Separators stay in their slots, including the last variant's optional comma.
    if gap.trim() != if variants { "," } else { "" }
        || trailing_comment(&text[b.end..], variants)
        || parsed
            .diagnostics()
            .iter()
            .any(|d| d.span.is_none_or(|s| s.start <= b.end && a.start <= s.end))
    {
        return Ok(None);
    }
    if !gap.contains('\n') {
        if text[a.start..b.end].contains('\n') {
            return Ok(None);
        }
        // Inline siblings share a single indentation prefix.
        a.start = left.body_span().start;
        if selection.start < a.start {
            return Ok(None);
        }
    } else if a.start != 0 && !text[..a.start].ends_with('\n') {
        // A line-leading doc cannot be moved behind another line's code.
        return Ok(None);
    }
    for token in parsed
        .tokens()
        .take_while(|token| token.span().start < b.end)
    {
        cancel.check()?;
        let span = token.span();
        if span.end > a.start
            && ((token.kind() == SyntaxKind::LineComment && token.text().starts_with("//!"))
                || (token.kind() == SyntaxKind::BlockComment && span.start < a.start))
        {
            return Ok(None);
        }
    }
    let first = &text[a.start..a.end];
    let second = &text[b.start..b.end];
    if first == second {
        return Ok(None);
    }
    let moved = |position| match direction {
        Direction::Up => position - b.start,
        Direction::Down => second.len() + gap.len() + (position - a.start),
    };
    Ok(Some(Edit {
        range: Span::new(a.start, b.end),
        replacement: [second, gap, first].concat(),
        selection: Span::new(moved(selection.start), moved(selection.end)),
    }))
}

fn neighbors<'a>(
    mut parent: NodeRef<'a>,
    text: &str,
    selection: Span,
    direction: Direction,
    cancel: &CancellationToken,
) -> Result<Option<(NodeRef<'a>, NodeRef<'a>)>, Cancelled> {
    loop {
        let mut siblings = parent.children().peekable();
        let mut previous = None;
        let item = loop {
            cancel.check()?;
            let Some(child) = siblings.next() else {
                return Ok(None);
            };
            let end = child.body_span().end;
            // Keep a caret at line end on this item, but give a shared
            // boundary to the sibling starting there.
            if end > selection.start
                || (end == selection.start
                    && siblings
                        .peek()
                        .is_none_or(|next| next.body_span().start != end))
            {
                break child;
            }
            previous = Some(child);
        };
        let span = extent(text, item);
        if selection.start < span.start || selection.end > span.end {
            return Ok(None);
        }
        // Once inside a member list, never fall back to moving its owner at
        // the first/last member, on an unsupported member or across siblings.
        if let Some(inner) = inner_scope(item, selection.start) {
            parent = inner;
            continue;
        }
        if item.children().any(|child| {
            matches!(child, NodeRef::BlockExpr(_) | NodeRef::FieldList(_))
                && inside(child, selection.start)
        }) {
            return Ok(None);
        }
        return Ok(match direction {
            Direction::Up => previous.map(|before| (before, item)),
            Direction::Down => siblings.next().map(|after| (item, after)),
        });
    }
}

fn movable(node: NodeRef<'_>) -> bool {
    // A missing terminator can be diagnosed at the next sibling's first token.
    let complete = |body: &FunctionBody| match body {
        FunctionBody::Block(block) => block
            .as_ref()
            .is_some_and(|block| block.close.as_ref().is_some()),
        FunctionBody::Declaration(semi) => semi.as_ref().is_some(),
    };
    match node {
        NodeRef::FnDef(item) => complete(&item.data().body),
        NodeRef::MethodDef(item) => complete(&item.data().body),
        NodeRef::StructDef(item) => {
            item.is_unit()
                || item
                    .field_list()
                    .is_some_and(|fields| fields.data().close.as_ref().is_some())
        }
        NodeRef::EnumDef(item) => item
            .variant_list()
            .is_some_and(|list| list.data().close.as_ref().is_some()),
        NodeRef::ImplBlock(item) => item.data().close.as_ref().is_some(),
        NodeRef::TraitDef(item) => item.data().close.as_ref().is_some(),
        NodeRef::Variant(item) => {
            item.name().is_some()
                && match &item.data().payload {
                    None => true,
                    Some(VariantPayload::Named(payload)) => payload.close.as_ref().is_some(),
                    Some(VariantPayload::Tuple(payload)) => payload.close.as_ref().is_some(),
                }
        }
        _ => false,
    }
}

fn inside(node: NodeRef<'_>, offset: usize) -> bool {
    let span = node.body_span();
    span.start < offset && offset < span.end
}

fn inner_scope(item: NodeRef<'_>, offset: usize) -> Option<NodeRef<'_>> {
    match item {
        NodeRef::ModuleDef(_) | NodeRef::EnumDef(_) => item.children().find(|child| {
            matches!(child, NodeRef::ModuleBody(_) | NodeRef::VariantList(_))
                && inside(*child, offset)
        }),
        NodeRef::ImplBlock(_) | NodeRef::TraitDef(_) if inside(item, offset) => item
            .elements()
            .into_iter()
            .find_map(|element| match element {
                ElementRef::Token(token)
                    if token.kind() == SyntaxKind::LBrace && token.span().end <= offset =>
                {
                    Some(item)
                }
                _ => None,
            }),
        _ => None,
    }
}

fn extent(text: &str, node: NodeRef<'_>) -> Span {
    let mut span = declaration_range(node);
    let line = text[..span.start].rfind('\n').map_or(0, |i| i + 1);
    if text[line..span.start].trim().is_empty() {
        span.start = line;
    }
    span
}

fn trailing_comment(tail: &str, variant: bool) -> bool {
    let rest = tail.trim_start_matches([' ', '\t']);
    let rest = if variant {
        rest.strip_prefix(',')
            .unwrap_or(rest)
            .trim_start_matches([' ', '\t'])
    } else {
        rest
    };
    rest.starts_with("//") || rest.starts_with("/*")
}
