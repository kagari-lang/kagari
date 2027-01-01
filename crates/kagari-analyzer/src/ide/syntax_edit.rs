//! Single-document editing over physical syntax, independent of project readiness.

mod movement;

#[cfg(test)]
mod tests;

use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    span::Span,
};
use kagari_source::source::SourceFile;
use kagari_syntax::{
    lexer::lex_with_cancellation,
    token::TokenKind::{
        self, Comma, Dot, Ident, LBrace, LBracket, LParen, Question, RBrace, RBracket, RParen, Semi,
    },
};
use serde::Deserialize;

/// A single replacement in input bytes. The new selection is relative to
/// `replacement`, so clients need not rebuild the entire edited source.
#[derive(Debug)]
pub struct Edit {
    pub range: Span,
    pub replacement: String,
    pub selection: Span,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Up,
    Down,
}

/// Exchange the selected declaration with its immediate sibling in the same scope.
pub fn move_item(
    input: &SourceFile,
    selection: Span,
    direction: Direction,
    cancel: &CancellationToken,
) -> Result<Option<Edit>, Cancelled> {
    cancel.check()?;
    if input.text().get(selection.start..selection.end).is_none() {
        return Ok(None);
    }
    movement::plan(input, selection, direction, cancel)
}

/// Join the selected line breaks, or the next break for a single-line selection.
/// Only change whitespace: commas, semicolons and block tails retain their roles.
pub fn join_lines(
    input: &SourceFile,
    selection: Span,
    cancel: &CancellationToken,
) -> Result<Option<Edit>, Cancelled> {
    cancel.check()?;
    let text = input.text();
    let Some(selected) = text.get(selection.start..selection.end) else {
        return Ok(None);
    };
    let Some(offset) = text[selection.start..].find('\n') else {
        return Ok(None);
    };
    let first = selection.start + offset;
    let last = selected.rfind('\n').map_or(first, |i| selection.start + i);
    let tokens = lex_with_cancellation(text, cancel)?;
    let index = tokens.partition_point(|token| token.span.end <= first);
    if index == 0 {
        return Ok(None);
    }
    let start = tokens[index].span.start;
    let mut copied = start;
    let mut replacement = String::new();
    let mut caret = 0;
    for window in tokens[index - 1..].windows(3) {
        cancel.check()?;
        let [left, gap, right] = window else {
            unreachable!()
        };
        let span = gap.span;
        if !text[span.start..span.end].contains('\n') {
            continue;
        }
        if gap.kind != TokenKind::Whitespace
            || left.kind.is_trivia()
            || right.kind.is_trivia()
            || left.kind == TokenKind::Unknown
            || matches!(right.kind, TokenKind::Eof | TokenKind::Unknown)
            || (span.start < first && text[span.start..first].contains('\n'))
            || (span.end > last && text[last + 1..span.end].contains('\n'))
        {
            return Ok(None);
        }
        replacement.push_str(&text[copied..span.start]);
        if !tight(&left.kind, &right.kind) {
            replacement.push(' ');
        }
        if span.start == start {
            caret = replacement.len();
        }
        if span.end > last {
            return Ok(Some(Edit {
                range: Span::new(start, span.end),
                replacement,
                selection: Span::new(caret, caret),
            }));
        }
        copied = span.end;
    }
    Ok(None)
}

fn tight(left: &TokenKind, right: &TokenKind) -> bool {
    matches!(left, LParen | LBracket)
        || matches!(right, RParen | RBracket | Comma | Semi | Question)
        || matches!(
            (left, right),
            (LBrace, RBrace) | (Dot, Ident) | (Ident | RParen | RBracket, Dot)
        )
}
