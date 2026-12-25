//! Cursor roles from the retained physical parse, including incomplete input.

use crate::ide::cursor::{first_at_or_after, previous_token};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identifier::Keyword,
    span::Span,
};
use kagari_syntax::{
    ast::{
        borrow::{Ast, AstNode},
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
mod grammar;

use self::attribute::argument_context;

#[cfg(test)]
mod tests;

pub(super) struct CompletionSite<'a> {
    pub(super) kind: SiteKind<'a>,
    pub(super) prefix: &'a str,
    pub(super) replacement: Span,
    pub(super) following: Option<TokenKind>,
    /// Last non-trivia token before the replacement, even in a recovered gap.
    pub(super) previous: Option<LexicalToken<'a>>,
    /// Physical syntax from the outer module through the innermost node at the site.
    pub(super) enclosing: Vec<NodeRef<'a>>,
}

pub(super) enum SiteKind<'a> {
    Names(NameRole),
    ModuleFile,
    Member(usize),
    Path {
        segments: Vec<&'a str>,
        role: NameRole,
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
    Keywords(&'static [&'static str]),
    Import,
    Statement,
    AfterIf,
    Expression,
    Condition,
    Interpolation,
    Pattern,
    Type,
    Bound,
}

const MODULE: NameRole = NameRole::Keywords(&[
    "async", "const", "enum", "fn", "host", "impl", "mod", "native", "pub", "static", "struct",
    "trait", "type", "use", "value",
]);

impl NameRole {
    pub(super) fn is_value(self) -> bool {
        matches!(
            self,
            Self::Statement
                | Self::AfterIf
                | Self::Expression
                | Self::Condition
                | Self::Interpolation
        )
    }

    pub(super) fn import_namespace(self) -> Option<NameNamespace> {
        match self {
            Self::Type | Self::Bound => Some(NameNamespace::Type),
            Self::Statement | Self::AfterIf | Self::Expression | Self::Condition => {
                Some(NameNamespace::Value)
            }
            _ => None,
        }
    }
}

/// Uses of the edited name that constrain adding invocation syntax.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ValueUse {
    Operand,
    Callee,
    Place,
    Qualifier,
}

impl<'a> CompletionSite<'a> {
    pub(super) fn value_use(&self) -> ValueUse {
        match self.following {
            Some(TokenKind::LParen) => return ValueUse::Callee,
            Some(TokenKind::ColonColon) => return ValueUse::Qualifier,
            _ => {}
        }
        // A callee or assignment target can be parenthesized. Stop at the
        // first other expression so an argument or index stays an operand.
        let mut nodes = self.enclosing.iter().rev().copied();
        let Some(leaf @ (NodeRef::PathExpr(_) | NodeRef::FieldExpr(_))) =
            nodes.find(|node| node.expression().is_some())
        else {
            return ValueUse::Operand;
        };
        let mut span = leaf.body_span();
        for parent in nodes {
            match parent {
                NodeRef::ParenExpr(_) => span = parent.body_span(),
                NodeRef::AssignStmt(stmt)
                    if stmt.target().is_some_and(|it| it.body_span() == span) =>
                {
                    return ValueUse::Place;
                }
                NodeRef::CallExpr(call)
                    if call.callee().is_some_and(|it| it.body_span() == span) =>
                {
                    return ValueUse::Callee;
                }
                _ => break,
            }
        }
        ValueUse::Operand
    }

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
            if literal.text().starts_with('"')
                && !literal.text().contains(['\r', '\n'])
                && (literal.lexical_kind() == TokenKind::String
                    || literal.lexical_kind() == TokenKind::Unknown
                        && literal.text()[1..]
                            .bytes()
                            .all(|b| b == b'_' || b.is_ascii_alphanumeric()))
            {
                let replacement = literal.span();
                let (enclosing, _) = enclosing_nodes(body, replacement, None, cancel)?;
                let segments = if let Some(path) = argument_context(&enclosing, offset, true) {
                    Some(path)
                } else {
                    attribute::first_argument(
                        body,
                        previous_token(body, split - 1, cancel)?,
                        true,
                        cancel,
                    )?
                };
                if let Some(segments) = segments {
                    return Ok(Some(Self {
                        kind: SiteKind::Attribute { segments },
                        prefix: &text[replacement.start + 1..offset],
                        replacement,
                        following: None,
                        previous: None,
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
            .or_else(|| word.is_some().then_some(replacement))
            .or_else(|| previous.map(|(_, token)| token.span()))
            .unwrap_or(replacement);
        // A typed prefix can already belong to another recovered node. Walk
        // both sides together, keeping the original word for semantic queries.
        let left_focus = previous
            .map(|(_, token)| token.span())
            .filter(|span| *span != focus && qualifier.is_none());
        let (mut enclosing, left) = enclosing_nodes(body, focus, left_focus, cancel)?;
        let before = if left.is_empty() { &enclosing } else { &left };
        let cursor = Cursor {
            body,
            previous,
            qualifier,
            replacement,
            offset,
        };
        let Some(kind) = classify(&cursor, &enclosing, before, cancel)? else {
            return Ok(None);
        };
        if word.is_none() {
            grammar::leave_completed(&mut enclosing, &kind, replacement.start);
        }
        let mut following = None;
        for token in body.tokens().skip(after) {
            cancel.check()?;
            if !token.lexical_kind().is_trivia() {
                following = Some(token.lexical_kind());
                break;
            }
        }
        Ok(Some(Self {
            kind,
            prefix: &text[replacement.start..offset],
            replacement,
            following,
            previous: previous.map(|(_, token)| token),
            enclosing,
        }))
    }
}

struct Cursor<'a> {
    body: NodeRef<'a>,
    previous: Option<(usize, LexicalToken<'a>)>,
    qualifier: Option<LexicalToken<'a>>,
    replacement: Span,
    offset: usize,
}

fn enclosing_nodes<'a>(
    body: NodeRef<'a>,
    focus: Span,
    left_focus: Option<Span>,
    cancel: &CancellationToken,
) -> Result<(Vec<NodeRef<'a>>, Vec<NodeRef<'a>>), Cancelled> {
    let mut enclosing = Vec::new();
    let mut left = Vec::new();
    body.visit(&mut |node| {
        if cancel.check().is_err() {
            return false;
        }
        let span = node.body_span();
        let contains = |target: Span| {
            span.start <= target.start && target.start < span.end && target.end <= span.end
        };
        let here = enclosing.is_empty() || contains(focus);
        let prior = left_focus.is_some_and(|focus| left.is_empty() || contains(focus));
        if here {
            enclosing.push(node);
        }
        if prior {
            left.push(node);
        }
        here || prior
    });
    cancel.check()?;
    Ok((enclosing, left))
}

fn classify<'a>(
    cursor: &Cursor<'a>,
    enclosing: &[NodeRef<'a>],
    before: &[NodeRef<'a>],
    cancel: &CancellationToken,
) -> Result<Option<SiteKind<'a>>, Cancelled> {
    let Cursor {
        body,
        previous,
        qualifier,
        replacement,
        offset,
    } = *cursor;
    let mut nodes = enclosing.iter().rev().copied();
    if previous.is_some_and(|(_, token)| {
        token.lexical_kind() == TokenKind::FormatOpen && token.span().end == replacement.start
    }) {
        return Ok(Some(SiteKind::Names(NameRole::Interpolation)));
    }
    if enclosing
        .iter()
        .any(|node| matches!(node, NodeRef::InterpolatedString(_)))
        && !previous.is_some_and(|(_, token)| token.lexical_kind() == TokenKind::FormatEnd)
    {
        return Ok(None);
    }
    if !previous.is_some_and(|(_, token)| token.lexical_kind() == TokenKind::RBracket)
        && let Some(attribute) = nodes.clone().find_map(|node| match node {
            NodeRef::Attribute(attribute) => Some(attribute),
            _ => None,
        })
    {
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
    if let Some(segments) = attribute_head(body, previous, cancel)?
        .or(attribute::first_argument(body, previous, false, cancel)?)
    {
        return Ok(Some(SiteKind::Attribute { segments }));
    }
    let import = before
        .iter()
        .any(|node| matches!(node, NodeRef::UseDecl(_)));
    if let Some((_, separator)) = previous {
        match separator.lexical_kind() {
            TokenKind::ModKw => {
                let Some(NodeRef::ModuleDef(item)) = before.last() else {
                    return Ok(None);
                };
                let own_name = item
                    .name()
                    .is_some_and(|name| name.body_span() == replacement);
                return Ok((item.body().is_none()
                    && (replacement.start == replacement.end || own_name))
                    .then_some(SiteKind::ModuleFile));
            }
            TokenKind::Dot if !import => return Ok(Some(SiteKind::Member(separator.span().end))),
            TokenKind::ColonColon => {
                let Some(qualifier) = qualifier else {
                    return Ok(None);
                };
                let mut role = enclosing
                    .iter()
                    .rev()
                    .find_map(|node| match node {
                        NodeRef::Type(_) | NodeRef::QualifiedType(_) => Some(NameRole::Type),
                        NodeRef::TraitRef(_) | NodeRef::TraitBoundList(_) => Some(NameRole::Bound),
                        NodeRef::Pattern(_) => Some(NameRole::Pattern),
                        NodeRef::UseDecl(_) => Some(NameRole::Import),
                        _ => None,
                    })
                    .unwrap_or(NameRole::Expression);
                let mut segments = use_group_prefix(enclosing);
                let mut owner = None;
                if qualifier.lexical_kind() == TokenKind::Gt {
                    let Some((path, actual_role, actual_owner)) = applied_qualifier(enclosing)
                    else {
                        return Ok(None);
                    };
                    if role != NameRole::Pattern {
                        role = actual_role;
                    }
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
                    role,
                    owner,
                }));
            }
            _ => {}
        }
    }
    if import && let Some((_, token)) = previous {
        match token.lexical_kind() {
            TokenKind::UseKw | TokenKind::LBrace | TokenKind::Comma => {
                return Ok(Some(SiteKind::Path {
                    segments: use_group_prefix(before),
                    role: NameRole::Import,
                    owner: None,
                }));
            }
            TokenKind::AsKw => return Ok(None),
            _ if before.iter().any(|node| matches!(node, NodeRef::Path(_))) => {
                return Ok(Some(SiteKind::Names(NameRole::Keywords(&["as"]))));
            }
            _ => {}
        }
    }
    if let Some(owner) = struct_field(enclosing, offset) {
        return Ok(Some(SiteKind::StructField(owner)));
    }
    grammar::after(cursor, before, cancel)
}

/// Only an actual loop body admits a jump. The condition or iterable can
/// also be a block, or the parser can recover without a body altogether.
pub(super) fn enclosing_loop<'a>(nodes: &[NodeRef<'a>]) -> Option<NodeRef<'a>> {
    for (index, &node) in nodes.iter().enumerate().rev() {
        let body = match node {
            NodeRef::LoopExpr(expr) => expr.body(),
            NodeRef::ForExpr(expr) => expr.body(),
            NodeRef::WhileExpr(expr) => expr.body(),
            NodeRef::FnDef(_)
            | NodeRef::MethodDef(_)
            | NodeRef::ClosureExpr(_)
            | NodeRef::AsyncBlockExpr(_)
            | NodeRef::StaticDef(_)
            | NodeRef::ConstDef(_) => return None,
            _ => continue,
        };
        if let (Some(body), Some(NodeRef::BlockExpr(child))) = (body, nodes.get(index + 1))
            && child.body_span() == body.body_span()
        {
            return Some(node);
        }
    }
    None
}

fn applied_qualifier<'a>(
    enclosing: &[NodeRef<'a>],
) -> Option<(Ast<'a, Path>, NameRole, PathOwner<'a>)> {
    for (index, &node) in enclosing.iter().enumerate().rev() {
        match node {
            NodeRef::QualifiedType(qualified) => {
                let parent = index.checked_sub(1).and_then(|index| enclosing.get(index));
                let role = if matches!(parent, Some(NodeRef::PathExpr(_))) {
                    NameRole::Expression
                } else {
                    NameRole::Type
                };
                return Some((
                    qualified.trait_ref()?.path()?,
                    role,
                    PathOwner::Qualified(qualified),
                ));
            }
            NodeRef::PathExpr(expression) if let Some(arguments) = expression.generic_args() => {
                let path = expression.path()?;
                let range = Span::new(path.body_span().start, arguments.body_span().end);
                return Some((path, NameRole::Expression, PathOwner::Applied(range)));
            }
            NodeRef::Type(ty) => match ty.view() {
                TypeView::Applied(applied) => {
                    let path = applied.path()?;
                    let range =
                        Span::new(path.body_span().start, applied.arguments().body_span().end);
                    return Some((path, NameRole::Type, PathOwner::Applied(range)));
                }
                TypeView::Qualified(qualified) => {
                    return Some((
                        qualified.trait_ref()?.path()?,
                        NameRole::Type,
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

/// Module and associated constants share the restricted initializer language.
/// A recovered block there does not introduce a runtime statement slot.
pub(super) fn in_constant(enclosing: &[NodeRef<'_>]) -> bool {
    enclosing
        .iter()
        .any(|node| matches!(node, NodeRef::ConstDef(_)))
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
        | TokenKind::Float => offset < token.span().end,
        TokenKind::FormatStart | TokenKind::FormatText | TokenKind::FormatClose => {
            offset <= token.span().end
        }
        TokenKind::Unknown => {
            offset < token.span().end
                || offset == token.span().end && token.text().contains(['"', '\''])
        }
        _ => false,
    }
}
