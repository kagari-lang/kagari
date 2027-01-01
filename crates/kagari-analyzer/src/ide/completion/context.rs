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
mod neighbor;

use self::{attribute::argument_context, neighbor::Neighbor};
use std::array;

#[cfg(test)]
mod tests;

pub(super) struct CompletionSite<'a> {
    pub(super) kind: SiteKind<'a>,
    pub(super) prefix: &'a str,
    pub(super) replacement: Span,
    pub(super) following: Option<TokenKind>,
    pub(super) needs_separator: bool,
    neighbor: Neighbor,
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
    Literal,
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
            Self::Type | Self::Bound | Self::Literal => Some(NameNamespace::Type),
            Self::Statement | Self::AfterIf | Self::Expression | Self::Condition => {
                Some(NameNamespace::Value)
            }
            _ => None,
        }
    }
}

/// Uses of the edited name that constrain adding invocation syntax.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
            Some(TokenKind::ColonColon) if matches!(self.kind, SiteKind::Member(_)) => {
                return ValueUse::Callee;
            }
            Some(TokenKind::ColonColon) => return ValueUse::Qualifier,
            // In `m::¦n::f()` only the last segment is a callee. For
            // `m::¦f()` keep the actual callee role from the enclosing call.
            Some(TokenKind::Ident)
                if matches!(self.kind, SiteKind::Path { .. } | SiteKind::Member(_)) =>
            {
                match self.neighbor {
                    Neighbor::Call => return ValueUse::Operand,
                    Neighbor::PathContinuation => return ValueUse::Qualifier,
                    _ => {}
                }
            }
            _ => {}
        }

        // A callee or assignment target can be parenthesized. Stop at the
        // first other expression so an argument or index stays an operand.
        let mut nodes = self.enclosing.iter().rev().copied();
        let mut span = match nodes.find(|node| node.expression().is_some()) {
            Some(leaf @ (NodeRef::PathExpr(_) | NodeRef::FieldExpr(_))) => leaf.body_span(),
            // Before insertion `()` is an empty tuple. A single new expression
            // without a comma makes it a parenthesized callee instead.
            Some(NodeRef::TupleExpr(tuple))
                if tuple.data().elements.entries.is_empty()
                    && self
                        .previous
                        .is_some_and(|token| token.lexical_kind() == TokenKind::LParen)
                    && self.following == Some(TokenKind::RParen) =>
            {
                tuple.body_span()
            }
            _ => return ValueUse::Operand,
        };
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
                let [enclosing] = enclosing_nodes(body, [Some(replacement)], cancel)?;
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
                        needs_separator: false,
                        neighbor: Neighbor::Unknown,
                        previous: None,
                        enclosing,
                    }));
                }
            }
            return Ok(None);
        }
        let word = left
            .filter(|token| offset <= token.span().end && is_word(*token))
            .map(LexicalToken::span);
        let before = if word.is_some() { split - 1 } else { split };
        let replacement = word.unwrap_or(Span::new(offset, offset));
        // A touched suffix is part of the left token. The first token starting
        // at the cursor is never consumed by an ordinary name edit.
        let mut following = None;
        for token in body.tokens().skip(split) {
            cancel.check()?;
            if !token.lexical_kind().is_trivia() {
                following = Some(token);
                break;
            }
        }
        let previous = previous_token(body, before, cancel)?;
        let qualifier = match previous {
            Some((index, token)) if token.lexical_kind() == TokenKind::ColonColon => {
                previous_token(body, index, cancel)?.map(|(_, name)| name)
            }
            _ => None,
        };
        // A trailing :: can belong to the path or to a separate suffix.
        // In both cases the written qualifier identifies the lookup scope.
        let focus = qualifier
            .filter(|token| is_path_name(*token) || token.lexical_kind() == TokenKind::Gt)
            .map(LexicalToken::span)
            .or(word)
            .or_else(|| previous.map(|(_, token)| token.span()))
            .unwrap_or(replacement);
        // A typed prefix can already belong to another recovered node. Walk
        // both sides together, keeping the original word for semantic queries.
        let left_focus = previous
            .map(|(_, token)| token.span())
            .filter(|span| *span != focus && qualifier.is_none());
        let right_focus = following
            .filter(|token| is_word(*token) || token.lexical_kind() == TokenKind::Hash)
            .map(LexicalToken::span);
        let [mut enclosing, left, right] =
            enclosing_nodes(body, [Some(focus), left_focus, right_focus], cancel)?;
        let before = if left.is_empty() { &enclosing } else { &left };
        let cursor = Cursor {
            body,
            previous,
            qualifier,
            replacement,
            offset,
            following: following.map(LexicalToken::lexical_kind),
        };
        let Some(mut kind) = classify(&cursor, &enclosing, before, cancel)? else {
            return Ok(None);
        };
        // A recovered `el { ... }` after an if is still a keyword site.
        if let SiteKind::Names(role) | SiteKind::Path { role, .. } = &mut kind
            && role.is_value()
            && *role != NameRole::AfterIf
            && cursor.following != Some(TokenKind::ColonColon)
            && enclosing.iter().rev().any(|node| {
                let NodeRef::StructExpr(expr) = node else {
                    return false;
                };
                expr.path().is_some_and(|path| {
                    let span = path.body_span();
                    span.start <= replacement.start && replacement.end <= span.end
                })
            })
        {
            *role = NameRole::Literal;
        }
        if word.is_none() {
            grammar::leave_completed(&mut enclosing, &kind, replacement.start);
        }
        let neighbor = neighbor::classify(&cursor, &kind, &right, right_focus, cancel)?;
        // Attribute arguments use their own whole-token edit contract.
        let replacement = match following {
            Some(token)
                if matches!(kind, SiteKind::Attribute { .. })
                    && token.span().start == offset
                    && is_word(token) =>
            {
                token.span()
            }
            _ => replacement,
        };
        // An identifier can absorb digits and literal prefixes even though
        // the token to our right is not itself a replaceable word.
        let needs_separator = text
            .as_bytes()
            .get(replacement.end)
            .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_');
        Ok(Some(Self {
            kind,
            prefix: &text[replacement.start..offset],
            replacement,
            following: cursor.following,
            needs_separator,
            neighbor,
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
    following: Option<TokenKind>,
}

fn enclosing_nodes<'a, const N: usize>(
    body: NodeRef<'a>,
    targets: [Option<Span>; N],
    cancel: &CancellationToken,
) -> Result<[Vec<NodeRef<'a>>; N], Cancelled> {
    let mut paths = array::from_fn(|_| Vec::new());
    body.visit(&mut |node| {
        if cancel.check().is_err() {
            return false;
        }
        let span = node.body_span();
        let contains = |target: Span| {
            span.start <= target.start && target.start < span.end && target.end <= span.end
        };
        let mut descend = false;
        for (path, target) in paths.iter_mut().zip(targets) {
            if target.is_some_and(|target| path.is_empty() || contains(target)) {
                path.push(node);
                descend = true;
            }
        }
        descend
    });
    cancel.check()?;
    Ok(paths)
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
        ..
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
        // In `#[tool::]` the attribute owns the trailing separator, not its path.
        let trailing_separator = replacement.start == replacement.end
            && cursor.following == Some(TokenKind::RBracket)
            && qualifier.is_some_and(|name| name.span().end == span.end);
        let in_path = span.start <= replacement.start && replacement.end <= span.end;
        return Ok(
            (in_path || trailing_separator).then(|| SiteKind::Attribute {
                segments: path
                    .segments()
                    .take_while(|part| part.body_span().end <= replacement.start)
                    .map(|part| part.source_text())
                    .collect(),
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
