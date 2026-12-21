//! Cursor roles from the retained physical parse, including incomplete input.

use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identifier::Keyword,
    span::Span,
};
use kagari_syntax::{
    ast::{
        borrow::Ast,
        item::ImplBlock,
        misc::Path,
        module::ModuleSyntax,
        ty::QualifiedType,
        views::TypeView,
        visit::{ElementRef, LexicalToken, NodeRef},
    },
    token::TokenKind,
};
use kagari_types::names::NameNamespace;

mod attribute;

use self::attribute::argument_context;

#[cfg(test)]
mod tests;

pub(super) struct CompletionSite<'a> {
    pub(super) kind: SiteKind<'a>,
    pub(super) prefix: &'a str,
    pub(super) replacement: Span,
    pub(super) following_paren: bool,
    /// Physical syntax from the outer module through the innermost node at the site.
    pub(super) enclosing: Vec<NodeRef<'a>>,
}

pub(super) enum SiteKind<'a> {
    Names(NameRole),
    Member(usize),
    Path {
        segments: Vec<&'a str>,
        namespace: Option<NameNamespace>,
        import: bool,
        owner: Option<PathOwner<'a>>,
    },
    StructField(NodeRef<'a>),
    ImplMember(Ast<'a, ImplBlock>),
    Attribute {
        segments: Vec<&'a str>,
    },
}

#[derive(Clone, Copy)]
pub(super) enum PathOwner<'a> {
    Qualified(Ast<'a, QualifiedType>),
    Applied(Span),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NameRole {
    Module,
    Statement,
    Expression,
    Type,
    Bound,
}

impl<'a> CompletionSite<'a> {
    pub(super) fn at(
        syntax: &'a ModuleSyntax,
        offset: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<Self>, Cancelled> {
        cancel.check()?;
        let text = syntax.source().text();
        if !text.is_char_boundary(offset) {
            return Ok(None);
        }
        let body = NodeRef::ModuleBody(syntax.body());
        let split = first_at_or_after(body, offset);
        let left = split
            .checked_sub(1)
            .and_then(|index| body.tokens().nth(index));
        if let Some(literal) = left.filter(|token| blocks_completion(*token, offset)) {
            if literal.lexical_kind() == TokenKind::String && literal.text().starts_with('"') {
                let replacement = literal.span();
                let enclosing = enclosing_nodes(body, replacement, cancel)?;
                if let Some(segments) = argument_context(&enclosing, offset, true) {
                    return Ok(Some(Self {
                        kind: SiteKind::Attribute { segments },
                        prefix: &text[replacement.start + 1..offset],
                        replacement,
                        following_paren: false,
                        enclosing,
                    }));
                }
            }
            return Ok(None);
        }
        let word = left
            .filter(|token| offset <= token.span().end && is_word(*token))
            .map(|token| (split - 1, token.span()))
            .or_else(|| {
                let token = body.tokens().nth(split)?;
                (offset == token.span().start && is_word(token)).then_some((split, token.span()))
            });
        let before = word.map_or(split, |(index, _)| index);
        let after = word.map_or(split, |(index, _)| index + 1);
        let replacement = word.map_or(Span::new(offset, offset), |(_, span)| span);
        let previous = previous_token(body, before, cancel)?;
        let qualifier = match previous {
            Some((index, token)) if token.lexical_kind() == TokenKind::ColonColon => {
                previous_token(body, index, cancel)?.map(|(_, name)| name)
            }
            _ => None,
        };
        // The parser leaves a dangling :: outside ordinary Path nodes. Inspect
        // the typed name immediately before it, even when the leaf is missing.
        let focus = qualifier
            .filter(|token| is_path_name(*token) || token.lexical_kind() == TokenKind::Gt)
            .map(LexicalToken::span)
            .or_else(|| {
                previous
                    .filter(|(_, token)| {
                        word.is_none() && anchors_missing_role(token.lexical_kind())
                    })
                    .map(|(_, token)| token.span())
            })
            .unwrap_or(replacement);
        let enclosing = enclosing_nodes(body, focus, cancel)?;
        let Some(kind) = classify(
            body,
            &enclosing,
            previous,
            qualifier,
            replacement,
            offset,
            cancel,
        )?
        else {
            return Ok(None);
        };
        let mut following_paren = false;
        for token in body.tokens().skip(after) {
            cancel.check()?;
            if !token.lexical_kind().is_trivia() {
                following_paren = token.lexical_kind() == TokenKind::LParen;
                break;
            }
        }
        Ok(Some(Self {
            kind,
            prefix: &text[replacement.start..offset],
            replacement,
            following_paren,
            enclosing,
        }))
    }
}

fn enclosing_nodes<'a>(
    body: NodeRef<'a>,
    focus: Span,
    cancel: &CancellationToken,
) -> Result<Vec<NodeRef<'a>>, Cancelled> {
    let mut enclosing = Vec::new();
    body.visit(&mut |node| {
        if cancel.check().is_err() {
            return false;
        }
        let span = node.body_span();
        let contains = enclosing.is_empty()
            || span.start <= focus.start && focus.start < span.end && focus.end <= span.end;
        if contains {
            enclosing.push(node);
        }
        contains
    });
    cancel.check()?;
    Ok(enclosing)
}

fn classify<'a>(
    body: NodeRef<'a>,
    enclosing: &[NodeRef<'a>],
    previous: Option<(usize, LexicalToken<'a>)>,
    qualifier: Option<LexicalToken<'a>>,
    replacement: Span,
    offset: usize,
    cancel: &CancellationToken,
) -> Result<Option<SiteKind<'a>>, Cancelled> {
    let mut nodes = enclosing.iter().rev().copied();
    if let Some(attribute) = nodes.clone().find_map(|node| match node {
        NodeRef::Attribute(attribute) => Some(attribute),
        _ => None,
    }) {
        if (replacement.start != replacement.end
            || previous.is_some_and(|(_, token)| {
                matches!(token.lexical_kind(), TokenKind::LParen | TokenKind::Comma)
            }))
            && let Some(segments) = argument_context(enclosing, offset, false)
        {
            return Ok(Some(SiteKind::Attribute { segments }));
        }
        let Some(path) = attribute.path() else {
            return Ok(None);
        };
        let span = path.body_span();
        return Ok(
            (span.start <= replacement.start && replacement.end <= span.end).then(|| {
                SiteKind::Attribute {
                    segments: path
                        .segments()
                        .take_while(|part| part.body_span().end <= replacement.start)
                        .map(|part| part.source_text())
                        .collect(),
                }
            }),
        );
    }
    // A malformed attribute can lose its typed node when item lookahead fails.
    // Only the literal #[ + path head recovers an attribute in that case.
    if !enclosing
        .iter()
        .any(|node| matches!(node, NodeRef::BlockExpr(_)))
        && let Some(segments) = attribute_head(body, previous, cancel)?
    {
        return Ok(Some(SiteKind::Attribute { segments }));
    }
    let role = name_role(enclosing, previous.map(|(_, token)| token.lexical_kind()));
    let import = !previous.is_some_and(|(_, token)| token.lexical_kind() == TokenKind::Semi)
        && nodes
            .clone()
            .any(|node| matches!(node, NodeRef::UseDecl(_)));
    if let Some((_, separator)) = previous {
        match separator.lexical_kind() {
            TokenKind::Dot if !import => return Ok(Some(SiteKind::Member(separator.span().end))),
            TokenKind::ColonColon => {
                let Some(qualifier) = qualifier else {
                    return Ok(None);
                };
                let mut namespace = match role {
                    NameRole::Type | NameRole::Bound => NameNamespace::Type,
                    _ => NameNamespace::Value,
                };
                let mut segments = use_group_prefix(enclosing);
                let mut owner = None;
                if qualifier.lexical_kind() == TokenKind::Gt {
                    let Some((path, actual_namespace, actual_owner)) = applied_qualifier(enclosing)
                    else {
                        return Ok(None);
                    };
                    namespace = actual_namespace;
                    owner = Some(actual_owner);
                    segments.extend(path.segments().map(|part| part.source_text()));
                } else if let Some(path) = nodes.find_map(|node| match node {
                    NodeRef::Path(path) => Some(path),
                    _ => None,
                }) {
                    segments.extend(
                        path.segments()
                            .take_while(|name| name.body_span().end <= separator.span().start)
                            .map(|name| name.source_text()),
                    );
                } else if qualifier.lexical_kind() == TokenKind::SelfTypeKw {
                    // The expression parser admits Self:: only with a written tail.
                    segments.push(qualifier.text());
                } else {
                    return Ok(None);
                }
                return Ok(Some(SiteKind::Path {
                    segments,
                    namespace: (!import).then_some(namespace),
                    import,
                    owner,
                }));
            }
            _ => {}
        }
    }
    if import {
        if previous.is_some_and(|(_, token)| token.lexical_kind() == TokenKind::AsKw) {
            return Ok(None);
        }
        return Ok(Some(SiteKind::Path {
            segments: use_group_prefix(enclosing),
            namespace: None,
            import: true,
            owner: None,
        }));
    }
    if let Some(owner) = struct_field(enclosing, offset) {
        return Ok(Some(SiteKind::StructField(owner)));
    }
    if let Some(implementation) = impl_member(enclosing, offset) {
        return Ok(Some(SiteKind::ImplMember(implementation)));
    }
    Ok(Some(SiteKind::Names(role)))
}

fn applied_qualifier<'a>(
    enclosing: &[NodeRef<'a>],
) -> Option<(Ast<'a, Path>, NameNamespace, PathOwner<'a>)> {
    for (index, &node) in enclosing.iter().enumerate().rev() {
        match node {
            NodeRef::QualifiedType(qualified) => {
                let parent = index.checked_sub(1).and_then(|index| enclosing.get(index));
                let namespace = if matches!(parent, Some(NodeRef::PathExpr(_))) {
                    NameNamespace::Value
                } else {
                    NameNamespace::Type
                };
                return Some((
                    qualified.trait_ref()?.path()?,
                    namespace,
                    PathOwner::Qualified(qualified),
                ));
            }
            NodeRef::PathExpr(expression) if let Some(arguments) = expression.generic_args() => {
                let path = expression.path()?;
                let range = Span::new(path.body_span().start, arguments.body_span().end);
                return Some((path, NameNamespace::Value, PathOwner::Applied(range)));
            }
            NodeRef::Type(ty) => match ty.view() {
                TypeView::Applied(applied) => {
                    let path = applied.path()?;
                    let range =
                        Span::new(path.body_span().start, applied.arguments().body_span().end);
                    return Some((path, NameNamespace::Type, PathOwner::Applied(range)));
                }
                TypeView::Qualified(qualified) => {
                    return Some((
                        qualified.trait_ref()?.path()?,
                        NameNamespace::Type,
                        PathOwner::Qualified(qualified),
                    ));
                }
                _ => {}
            },
            _ => {}
        }
    }
    None
}

fn name_role(enclosing: &[NodeRef<'_>], previous: Option<TokenKind>) -> NameRole {
    let mut role = NameRole::Module;
    for &node in enclosing {
        role = match node {
            NodeRef::ModuleBody(_) => NameRole::Module,
            NodeRef::BlockExpr(_) => NameRole::Statement,
            NodeRef::TraitRef(_) | NodeRef::TraitBoundList(_) => NameRole::Bound,
            NodeRef::Type(_) | NodeRef::QualifiedType(_) | NodeRef::GenericArgList(_)
                if role != NameRole::Bound || matches!(node, NodeRef::GenericArgList(_)) =>
            {
                NameRole::Type
            }
            NodeRef::GenericParam(_) | NodeRef::WherePredicate(_) | NodeRef::TraitDef(_)
                if matches!(previous, Some(TokenKind::Colon | TokenKind::Plus)) =>
            {
                NameRole::Bound
            }
            NodeRef::BindingStmt(_)
            | NodeRef::Param(_)
            | NodeRef::ClosureParam(_)
            | NodeRef::ConstDef(_)
            | NodeRef::StaticDef(_)
            | NodeRef::Field(_)
                if previous == Some(TokenKind::Colon) =>
            {
                NameRole::Type
            }
            NodeRef::FnDef(_) | NodeRef::MethodDef(_) if previous == Some(TokenKind::Arrow) => {
                NameRole::Type
            }
            NodeRef::ImplBlock(_)
                if matches!(previous, Some(TokenKind::ImplKw | TokenKind::ForKw)) =>
            {
                NameRole::Type
            }
            NodeRef::TypeAlias(_) if previous == Some(TokenKind::Eq) => NameRole::Type,
            NodeRef::CastExpr(_) if previous == Some(TokenKind::AsKw) => NameRole::Type,
            NodeRef::BindingStmt(_) | NodeRef::ConstDef(_) | NodeRef::StaticDef(_)
                if previous == Some(TokenKind::Eq) =>
            {
                NameRole::Expression
            }
            NodeRef::AssignStmt(_)
            | NodeRef::MatchArm(_)
            | NodeRef::FieldInit(_)
            | NodeRef::PatternField(_)
            | NodeRef::Pattern(_) => NameRole::Expression,
            NodeRef::PathExpr(_) if role == NameRole::Statement => NameRole::Statement,
            _ if node.expression().is_some() => NameRole::Expression,
            _ => role,
        };
    }
    role
}

fn use_group_prefix<'a>(enclosing: &[NodeRef<'a>]) -> Vec<&'a str> {
    let mut segments = Vec::new();
    for pair in enclosing.windows(2) {
        if let [NodeRef::UseTree(tree), NodeRef::UseTreeList(_)] = pair
            && let Some(path) = tree.path()
        {
            segments.extend(path.segments().map(|name| name.source_text()));
        }
    }
    segments
}

fn struct_field<'a>(enclosing: &[NodeRef<'a>], offset: usize) -> Option<NodeRef<'a>> {
    for &node in enclosing.iter().rev() {
        match node {
            NodeRef::FieldInit(_) | NodeRef::PatternField(_)
                if delimiter(node, TokenKind::Colon).is_some_and(|colon| offset >= colon.end) =>
            {
                return None;
            }
            NodeRef::StructUpdateBase(_) => return None,
            NodeRef::StructExpr(expression)
                if inside_braces(NodeRef::FieldInitList(expression.field_list()), offset) =>
            {
                return Some(node);
            }
            NodeRef::Pattern(pattern) if pattern.is_struct() && inside_braces(node, offset) => {
                return Some(node);
            }
            _ => {}
        }
    }
    None
}

fn impl_member<'a>(enclosing: &[NodeRef<'a>], offset: usize) -> Option<Ast<'a, ImplBlock>> {
    for &node in enclosing.iter().rev() {
        match node {
            NodeRef::MethodDef(_) | NodeRef::AssociatedType(_) | NodeRef::ConstDef(_) => {
                return None;
            }
            NodeRef::ImplBlock(implementation) => {
                return (implementation.trait_ref().is_some() && inside_braces(node, offset))
                    .then_some(implementation);
            }
            _ => {}
        }
    }
    None
}

fn inside_braces(node: NodeRef<'_>, offset: usize) -> bool {
    let mut opened = false;
    for element in node.elements() {
        let ElementRef::Token(token) = element else {
            continue;
        };
        match token.lexical_kind() {
            TokenKind::LBrace if !opened => opened = token.span().end <= offset,
            TokenKind::RBrace if opened => return offset <= token.span().start,
            _ => {}
        }
    }
    opened
}

fn delimiter(node: NodeRef<'_>, kind: TokenKind) -> Option<Span> {
    node.elements()
        .into_iter()
        .find_map(|element| match element {
            ElementRef::Token(token) if token.lexical_kind() == kind => Some(token.span()),
            _ => None,
        })
}

fn attribute_head<'a>(
    body: NodeRef<'a>,
    mut previous: Option<(usize, LexicalToken<'a>)>,
    cancel: &CancellationToken,
) -> Result<Option<Vec<&'a str>>, Cancelled> {
    let mut segments = Vec::new();
    while let Some((index, token)) = previous {
        match token.lexical_kind() {
            TokenKind::ColonColon => {
                let Some((index, name)) = previous_token(body, index, cancel)? else {
                    break;
                };
                if !is_path_name(name) {
                    break;
                }
                segments.push(name.text());
                previous = previous_token(body, index, cancel)?;
            }
            TokenKind::LBracket => {
                if previous_token(body, index, cancel)?
                    .is_some_and(|(_, hash)| hash.lexical_kind() == TokenKind::Hash)
                {
                    segments.reverse();
                    return Ok(Some(segments));
                }
                break;
            }
            _ => break,
        }
    }
    Ok(None)
}

fn first_at_or_after(body: NodeRef<'_>, offset: usize) -> usize {
    let (mut start, mut end) = (0, body.tokens().len());
    // nth is direct indexing into the retained lexical range.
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

fn previous_token<'a>(
    body: NodeRef<'a>,
    before: usize,
    cancel: &CancellationToken,
) -> Result<Option<(usize, LexicalToken<'a>)>, Cancelled> {
    for index in (0..before).rev() {
        cancel.check()?;
        let token = body
            .tokens()
            .nth(index)
            .expect("index within retained tokens");
        if !token.lexical_kind().is_trivia() {
            return Ok(Some((index, token)));
        }
    }
    Ok(None)
}

fn anchors_missing_role(kind: TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Dot
            | TokenKind::DotDot
            | TokenKind::Colon
            | TokenKind::Arrow
            | TokenKind::FatArrow
            | TokenKind::Eq
            | TokenKind::Plus
            | TokenKind::Comma
            | TokenKind::Semi
            | TokenKind::LBrace
            | TokenKind::LParen
            | TokenKind::LBracket
            | TokenKind::Lt
            | TokenKind::UseKw
            | TokenKind::WhereKw
            | TokenKind::AsKw
            | TokenKind::ImplKw
            | TokenKind::ForKw
            | TokenKind::ReturnKw
            | TokenKind::FormatOpen
    )
}

fn is_path_name(token: LexicalToken<'_>) -> bool {
    matches!(
        token.lexical_kind(),
        TokenKind::Ident
            | TokenKind::CrateKw
            | TokenKind::SelfKw
            | TokenKind::SelfTypeKw
            | TokenKind::SuperKw
    )
}

fn is_word(token: LexicalToken<'_>) -> bool {
    token.lexical_kind() == TokenKind::Ident || Keyword::from_spelling(token.text()).is_some()
}

fn blocks_completion(token: LexicalToken<'_>, offset: usize) -> bool {
    match token.lexical_kind() {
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
