//! Comment attachment is derived from original token neighbors, independent of width.

use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_syntax::{ast::visit::LexicalToken, kind::SyntaxKind, parser::Parse, token::TokenKind};
use std::{collections::BTreeMap, iter};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Attachment {
    Leading,
    Trailing,
    Dangling,
}

pub(crate) struct Comments(BTreeMap<usize, Attachment>);

impl Comments {
    pub fn collect(parsed: &Parse, cancel: &CancellationToken) -> Result<Self, Cancelled> {
        let mut attachments = BTreeMap::new();
        for observed in tokens_with_attachment(parsed.source().text(), parsed.tokens(), cancel) {
            let (token, attachment) = observed?;
            if let Some(attachment) = attachment {
                attachments.insert(token.span().start, attachment);
            }
        }
        Ok(Self(attachments))
    }

    pub fn attachment(&self, token: &LexicalToken<'_>) -> Option<Attachment> {
        self.0.get(&token.span().start).copied()
    }
}

/// Streams physical non-whitespace tokens, classifying comments after removing
/// any caller-selected grammar-neutral punctuation.
pub(crate) fn tokens_with_attachment<'a>(
    source: &'a str,
    tokens: impl Iterator<Item = LexicalToken<'a>> + 'a,
    cancel: &'a CancellationToken,
) -> impl Iterator<Item = Result<(LexicalToken<'a>, Option<Attachment>), Cancelled>> {
    let mut tokens = tokens
        .filter(|token| token.lexical_kind() != TokenKind::Whitespace)
        .peekable();
    let mut previous = None;
    iter::from_fn(move || {
        let token = tokens.next()?;
        Some(cancel.check().map(|()| {
            let attachment = is_comment(token.kind())
                .then(|| classify(previous, token, tokens.peek().copied(), source));
            previous = Some(token);
            (token, attachment)
        }))
    })
}

pub(crate) fn classify(
    previous: Option<LexicalToken<'_>>,
    comment: LexicalToken<'_>,
    next: Option<LexicalToken<'_>>,
    source: &str,
) -> Attachment {
    let start = comment.span().start;
    let same_line =
        previous.is_some_and(|token| !source[token.span().end..start].contains(['\r', '\n']));
    let after_open = previous.is_some_and(|token| {
        matches!(
            token.kind(),
            SyntaxKind::LBrace | SyntaxKind::LParen | SyntaxKind::LBracket
        )
    });
    let before_close = next.is_none_or(|token| {
        matches!(
            token.kind(),
            SyntaxKind::RBrace | SyntaxKind::RParen | SyntaxKind::RBracket
        )
    });
    if same_line && !after_open {
        Attachment::Trailing
    } else if after_open && before_close {
        Attachment::Dangling
    } else {
        Attachment::Leading
    }
}

pub(crate) fn is_comment(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::LineComment | SyntaxKind::BlockComment)
}

pub(crate) fn has_blank_line(gap: &str, cancel: &CancellationToken) -> Result<bool, Cancelled> {
    let mut breaks = 0;
    let mut after_cr = false;
    for chunk in gap.as_bytes().chunks(4096) {
        cancel.check()?;
        for &byte in chunk {
            if byte == b'\r' || byte == b'\n' && !after_cr {
                breaks += 1;
                if breaks == 2 {
                    return Ok(true);
                }
            }
            after_cr = byte == b'\r';
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kagari_source::source::SourceFile;
    use kagari_syntax::parser::{ParseOptions, parse};

    #[test]
    fn attachment_uses_source_neighbors_and_preserves_nested_text() {
        let text = "// leading\nfn run() { /* dangling /* inner */ */ } // trailing";
        let parsed = parse(
            &SourceFile::new("comments.kgr", text),
            ParseOptions::default(),
            &Default::default(),
        )
        .expect("fresh cancellation token");
        let comments = Comments::collect(&parsed, &Default::default()).unwrap();
        let actual: Vec<_> = parsed
            .tokens()
            .filter_map(|token| comments.attachment(&token))
            .collect();
        assert_eq!(
            actual,
            [
                Attachment::Leading,
                Attachment::Dangling,
                Attachment::Trailing
            ]
        );
    }
}
