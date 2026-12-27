//! Cursor positions of positional attribute arguments.

use super::{attribute_head, previous_token};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_lint::policy::attribute_level;
use kagari_syntax::{
    ast::visit::{ElementRef, LexicalToken, NodeRef},
    token::TokenKind,
};

/// Item lookahead cannot attach an attribute until its parentheses close.
/// Admit a first positional argument only for a literal `#[path(` prefix.
pub(super) fn first_argument<'a>(
    body: NodeRef<'a>,
    previous: Option<(usize, LexicalToken<'a>)>,
    quoted: bool,
    cancel: &CancellationToken,
) -> Result<Option<Vec<&'a str>>, Cancelled> {
    let Some((open, token)) = previous else {
        return Ok(None);
    };
    if token.lexical_kind() != TokenKind::LParen {
        return Ok(None);
    }
    let Some((index, name)) = previous_token(body, open, cancel)? else {
        return Ok(None);
    };
    if name.lexical_kind() != TokenKind::Ident {
        return Ok(None);
    }
    let Some(mut path) = attribute_head(body, previous_token(body, index, cancel)?, cancel)? else {
        return Ok(None);
    };
    path.push(name.text());
    Ok(argument_path(&path, quoted).then_some(path))
}

fn argument_path(path: &[&str], quoted: bool) -> bool {
    match path {
        ["derive" | "cfg"] => !quoted,
        [namespace, name] => attribute_level(namespace, name).is_some(),
        _ => false,
    }
}

pub(super) fn argument_context<'a>(
    enclosing: &[NodeRef<'a>],
    offset: usize,
    quoted: bool,
) -> Option<Vec<&'a str>> {
    let (index, attribute) = enclosing
        .iter()
        .enumerate()
        .rev()
        .find_map(|(index, node)| {
            let NodeRef::Attribute(attribute) = *node else {
                return None;
            };
            Some((index, attribute))
        })?;
    for node in &enclosing[index + 1..] {
        if matches!(node, NodeRef::AttributeList(_))
            || matches!(node, NodeRef::AttributeArg(argument) if argument.data().key.is_some())
        {
            return None;
        }
    }
    let text = attribute.source().text();
    let path: Vec<_> = attribute
        .path()?
        .segments()
        .map(|name| {
            let span = name.body_span();
            &text[span.start..span.end]
        })
        .take(3)
        .collect();
    if !argument_path(&path, quoted) {
        return None;
    }
    let args = attribute.args()?;
    let mut start = None;
    let mut end = args.body_span().end;
    for element in NodeRef::AttributeArgs(args).elements() {
        let ElementRef::Token(token) = element else {
            continue;
        };
        match token.lexical_kind() {
            TokenKind::LParen => start = Some(token.span().end),
            TokenKind::RParen => end = token.span().start,
            _ => {}
        }
    }
    (start? <= offset && offset <= end).then_some(path)
}
