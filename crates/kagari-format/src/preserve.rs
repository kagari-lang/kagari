//! Final-document preservation shared by whole-file and range formatting.

use crate::{FormatError, comma, comments::tokens_with_attachment, range::recovery::Recovery};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    span::Span,
};
use kagari_source::source::SourceFile;
use kagari_syntax::{
    ast::visit::{ElementRef, LexicalToken, NodeRef},
    parser::{Parse, ParseOptions, parse},
    token::TokenKind,
};
use std::collections::HashSet;

#[derive(Default)]
struct OptionalCommas {
    before: HashSet<usize>,
    after: HashSet<usize>,
}

pub(crate) fn verify(
    input: &Parse,
    output: &SourceFile,
    recovery: Option<(&Recovery<'_>, usize)>,
    cancel: &CancellationToken,
) -> Result<(), FormatError> {
    let output = parse(output, ParseOptions::default(), cancel)?;
    let before = input.module();
    let after = output.module();
    let (before, after, windows) = if let Some((recovery, end)) = recovery {
        let Some((item, windows)) = recovery.rebind(
            &after,
            input.diagnostics(),
            output.diagnostics(),
            end,
            cancel,
        )?
        else {
            return Err(FormatError::Preservation);
        };
        (recovery.item, item, windows.map(Some))
    } else {
        if !output.diagnostics().is_empty() {
            return Err(FormatError::Preservation);
        }
        (
            NodeRef::ModuleBody(before.body()),
            NodeRef::ModuleBody(after.body()),
            [None, None],
        )
    };
    let mut commas = OptionalCommas::default();
    if !same_structure(before, after, &mut commas, cancel)?
        || !same_tokens(input, &output, windows, &commas, cancel)?
    {
        return Err(FormatError::Preservation);
    }
    cancel.check()?;
    Ok(())
}

fn same_tokens(
    input: &Parse,
    output: &Parse,
    windows: [Option<Span>; 2],
    commas: &OptionalCommas,
    cancel: &CancellationToken,
) -> Result<bool, Cancelled> {
    let mut before = tokens_with_attachment(
        input.source().text(),
        tokens(input, windows[0]).filter(|token| !omit(*token, &commas.before)),
        cancel,
    );
    let mut after = tokens_with_attachment(
        output.source().text(),
        tokens(output, windows[1]).filter(|token| !omit(*token, &commas.after)),
        cancel,
    );
    loop {
        match (before.next().transpose()?, after.next().transpose()?) {
            (Some((prior, left)), Some((next, right)))
                if prior.lexical_kind() == next.lexical_kind()
                    && prior.text() == next.text()
                    && left == right => {}
            (None, None) => return Ok(true),
            _ => return Ok(false),
        }
    }
}

fn tokens(parsed: &Parse, window: Option<Span>) -> impl Iterator<Item = LexicalToken<'_>> {
    let (start, end) = window.map_or_else(
        || (0, parsed.tokens().len()),
        |window| {
            (
                token_at_or_after(parsed, window.start),
                token_at_or_after(parsed, window.end),
            )
        },
    );
    parsed.tokens().skip(start).take(end - start)
}

fn token_at_or_after(parsed: &Parse, offset: usize) -> usize {
    let (mut start, mut end) = (0, parsed.tokens().len());
    while start < end {
        let mid = start + (end - start) / 2;
        let token = parsed.tokens().nth(mid).expect("retained lexical index");
        if token.span().start < offset {
            start = mid + 1;
        } else {
            end = mid;
        }
    }
    start
}

fn same_structure(
    before: NodeRef<'_>,
    after: NodeRef<'_>,
    commas: &mut OptionalCommas,
    cancel: &CancellationToken,
) -> Result<bool, Cancelled> {
    cancel.check()?;
    if before.kind() != after.kind() {
        return Ok(false);
    }
    let mut after = elements(after, &mut commas.after);
    for prior in elements(before, &mut commas.before) {
        cancel.check()?;
        let same = match (prior, after.next()) {
            (ElementRef::Node(left), Some(ElementRef::Node(right))) => {
                same_structure(left, right, commas, cancel)?
            }
            (ElementRef::Token(left), Some(ElementRef::Token(right))) => {
                // This establishes syntax ownership. The lexical comparison
                // separately establishes the spelling of each surviving token.
                left.kind() == right.kind()
            }
            (ElementRef::Operator(left), Some(ElementRef::Operator(right))) => {
                left.kind() == right.kind()
            }
            _ => false,
        };
        if !same {
            return Ok(false);
        }
    }
    Ok(after.next().is_none())
}

fn elements<'a>(
    node: NodeRef<'a>,
    commas: &mut HashSet<usize>,
) -> impl Iterator<Item = ElementRef<'a>> + use<'a> {
    let elements = node.elements();
    let optional = comma::role(node, &elements).and_then(|role| role.written);
    if let Some(span) = optional {
        commas.insert(span.start);
    }
    elements.into_iter().filter(move |element| {
        !matches!(
            element,
            ElementRef::Token(token)
                if token.lexical_kind() == TokenKind::Whitespace || Some(token.span()) == optional
        )
    })
}

fn omit(token: LexicalToken<'_>, commas: &HashSet<usize>) -> bool {
    token.lexical_kind() == TokenKind::Comma && commas.contains(&token.span().start)
}

#[cfg(test)]
mod tests;
