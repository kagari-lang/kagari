//! Cursor positions of positional lint policy arguments.

use kagari_lint::policy::attribute_level;
use kagari_syntax::{
    ast::visit::{ElementRef, NodeRef},
    token::TokenKind,
};

pub(super) fn lint_rule_context<'a>(
    enclosing: &[NodeRef<'a>],
    offset: usize,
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
    let mut names = attribute.path()?.segments().map(|name| {
        let span = name.body_span();
        &text[span.start..span.end]
    });
    let (namespace, name) = (names.next()?, names.next()?);
    if names.next().is_some() || attribute_level(namespace, name).is_none() {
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
    (start? <= offset && offset <= end).then(|| vec![namespace, name])
}
