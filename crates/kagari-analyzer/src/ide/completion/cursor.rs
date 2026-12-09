use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identifier::Keyword,
    span::Span,
};
use kagari_syntax::{
    ast::{
        module::ModuleSyntax,
        visit::{LexicalToken, NodeRef},
    },
    token::TokenKind,
};
use kagari_types::names::NameNamespace;

pub(super) fn import_namespace(
    syntax: &ModuleSyntax,
    replacement: Span,
    cancel: &CancellationToken,
) -> Result<NameNamespace, Cancelled> {
    let mut node = NodeRef::ModuleBody(syntax.body());
    loop {
        cancel.check()?;
        if matches!(node, NodeRef::Type(_) | NodeRef::TraitRef(_)) {
            return Ok(NameNamespace::Type);
        }
        let child = node.children().find(|child| {
            let span = child.body_span();
            span.start <= replacement.start && replacement.end <= span.end
        });
        let Some(child) = child else {
            return Ok(NameNamespace::Value);
        };
        node = child;
    }
}

pub(super) struct CompletionSite<'a> {
    pub(super) kind: SiteKind,
    pub(super) prefix: &'a str,
    pub(super) replacement: Span,
}

pub(super) enum SiteKind {
    Lexical,
    Member(usize),
}

impl<'a> CompletionSite<'a> {
    pub(super) fn at(
        syntax: &'a ModuleSyntax,
        offset: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<Self>, Cancelled> {
        if !syntax.source().text().is_char_boundary(offset) {
            return Ok(None);
        }
        let body = NodeRef::ModuleBody(syntax.body());
        let split = first_at_or_after(body, offset);
        let left = split
            .checked_sub(1)
            .and_then(|index| body.tokens().nth(index));
        if left.is_some_and(|token| blocks_completion(token, offset)) {
            return Ok(None);
        }
        let word = left
            .filter(|token| offset <= token.span().end && is_word(*token))
            .map(|token| (split - 1, token.span()))
            .or_else(|| {
                let token = body.tokens().nth(split)?;
                (offset == token.span().start && is_word(token)).then_some((split, token.span()))
            });
        let (index, replacement) = word.unwrap_or((split, Span::new(offset, offset)));
        let mut kind = SiteKind::Lexical;
        for index in (0..index).rev() {
            cancel.check()?;
            let token = body
                .tokens()
                .nth(index)
                .expect("index within retained tokens");
            match token.lexical_kind() {
                TokenKind::Dot => kind = SiteKind::Member(token.span().end),
                TokenKind::ColonColon => return Ok(None),
                trivia if trivia.is_trivia() => continue,
                _ => {}
            }
            break;
        }
        Ok(Some(Self {
            kind,
            prefix: &syntax.source().text()[replacement.start..offset],
            replacement,
        }))
    }
}

fn first_at_or_after(body: NodeRef<'_>, offset: usize) -> usize {
    let (mut start, mut end) = (0, body.tokens().len());
    // The retained lexical iterator is a mapped token-index range; nth is direct
    // indexing and does not traverse or re-lex the preceding file contents.
    while start < end {
        let mid = start + (end - start) / 2;
        let token = body
            .tokens()
            .nth(mid)
            .expect("midpoint within retained tokens");
        if token.span().start < offset {
            start = mid + 1;
        } else {
            end = mid;
        }
    }
    start
}

fn is_word(token: LexicalToken<'_>) -> bool {
    token.lexical_kind() == TokenKind::Ident || Keyword::from_spelling(token.text()).is_some()
}

fn blocks_completion(token: LexicalToken<'_>, offset: usize) -> bool {
    match token.lexical_kind() {
        // An insertion at the end of a line comment is still part of the comment.
        TokenKind::LineComment => offset <= token.span().end,
        TokenKind::BlockComment => {
            offset < token.span().end || !token.text().ends_with("*/") && offset == token.span().end
        }
        TokenKind::String
        | TokenKind::ByteString
        | TokenKind::Char
        | TokenKind::ByteChar
        | TokenKind::Number
        | TokenKind::Float
        | TokenKind::FormatText => offset < token.span().end,
        _ => false,
    }
}
