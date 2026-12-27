//! A gap belongs to the grammar element immediately to its left. The
//! replacement word may have been parsed as the next statement or item.

use super::{Cursor, MODULE, NameRole, SiteKind, enclosing_loop, in_constant, previous_token};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_syntax::{
    ast::{borrow::AstNode, expr::Pattern, views::TypeView, visit::NodeRef},
    token::TokenKind,
};

const BINDING: NameRole = NameRole::Keywords(&["val", "var"]);
// A trait cannot declare async methods or close the implicit Self of a Native method.
const TRAIT: NameRole = NameRole::Keywords(&["const", "fn", "type"]);
const IMPL: NameRole = NameRole::Keywords(&["async", "const", "fn", "native", "pub"]);
const WHERE: NameRole = NameRole::Keywords(&["where"]);
const AS: NameRole = NameRole::Keywords(&["as"]);

/// A semicolon or closing brace may be the final token of many ancestors
/// at EOF. Keep the open body containing the next statement or declaration.
pub(super) fn leave_completed(nodes: &mut Vec<NodeRef<'_>>, kind: &SiteKind<'_>, at: usize) {
    let SiteKind::Names(role) = kind else { return };
    let index = match *role {
        NameRole::Statement | NameRole::AfterIf => nodes.iter().rposition(|node| {
            matches!(node, NodeRef::BlockExpr(block)
                if block.body_span().end > at || block.data().close.as_ref().is_none())
        }),
        MODULE => nodes.iter().rposition(|node| {
            matches!(node, NodeRef::ModuleBody(body)
                if body.body_span().end > at || body.data().close.as_ref().is_none_or(|close| close.as_ref().is_none()))
        }),
        _ => return,
    };
    if let Some(index) = index {
        nodes.truncate(index + 1);
    }
}

pub(super) fn after<'a>(
    cursor: &Cursor<'a>,
    nodes: &[NodeRef<'a>],
    cancel: &CancellationToken,
) -> Result<Option<SiteKind<'a>>, Cancelled> {
    let Some((index, previous)) = cursor.previous else {
        return Ok(Some(SiteKind::Names(MODULE)));
    };
    let token = previous.lexical_kind();
    let owner = nodes.last().copied();
    // A field or variant list can recover a missing close before an item
    // keyword, leaving a sibling item that still follows the list delimiter.
    if matches!(
        token,
        TokenKind::StaticKw | TokenKind::AsyncKw | TokenKind::NativeKw
    ) && let Some(NodeRef::ModuleBody(module)) = container(nodes)
        && let Some((_, left)) = previous_token(cursor.body, index, cancel)?
        && (left.lexical_kind() == TokenKind::Comma
            || left.lexical_kind() == TokenKind::LBrace
                && (module.data().open.is_none() || module.body_span().start != left.span().start))
    {
        return Ok(None);
    }
    // These continuations bypass ordinary value-keyword collection.
    if matches!(
        token,
        TokenKind::AsyncKw | TokenKind::ElseKw | TokenKind::RBracket
    ) && in_constant(nodes)
    {
        return Ok(None);
    }
    if matches!(token, TokenKind::LParen | TokenKind::RParen)
        && visibility_scope(cursor, index, token == TokenKind::RParen, cancel)?
    {
        let role = if token == TokenKind::LParen {
            Some(NameRole::Keywords(&["crate", "super"]))
        } else {
            after_visibility(nodes, previous.span().start)
        };
        return Ok(role.map(SiteKind::Names));
    }

    let role = match token {
        TokenKind::PubKw => after_visibility(nodes, previous.span().start),
        TokenKind::NativeKw => match container(nodes) {
            Some(NodeRef::ModuleBody(_)) => Some(NameRole::Keywords(&["async", "fn", "struct"])),
            Some(NodeRef::ImplBlock(_)) => Some(NameRole::Keywords(&["async", "fn"])),
            _ => None,
        },
        TokenKind::AsyncKw => {
            if matches!(container(nodes), Some(NodeRef::TraitDef(_))) {
                return Ok(None);
            }
            let local_item = matches!(owner, Some(NodeRef::AsyncBlockExpr(_)))
                && matches!(
                    nodes.iter().rev().nth(1),
                    Some(NodeRef::BlockExpr(_) | NodeRef::ExprStmt(_))
                );
            (!matches!(
                owner,
                Some(NodeRef::AsyncBlockExpr(_) | NodeRef::ClosureExpr(_))
            ) || local_item)
                .then_some(NameRole::Keywords(&["fn"]))
        }
        TokenKind::Ident
            if matches!(previous.text(), "value" | "host")
                && matches!(
                    owner,
                    Some(
                        NodeRef::ModuleBody(_)
                            | NodeRef::Error(_)
                            | NodeRef::StructDef(_)
                            | NodeRef::NativeTypeDef(_)
                    )
                ) =>
        {
            Some(NameRole::Keywords(&["struct"]))
        }
        // The parser retains a StaticDef only for module and named-body statics.
        // A rejected declaration in an anonymous body or member list is an error node.
        TokenKind::StaticKw => matches!(owner, Some(NodeRef::StaticDef(_))).then_some(BINDING),
        TokenKind::FnKw | TokenKind::TypeKw | TokenKind::ConstKw => {
            if let Some(NodeRef::ImplBlock(implementation)) = container(nodes)
                && implementation.trait_ref().is_some()
            {
                return Ok(Some(SiteKind::ImplMember(implementation)));
            }
            None
        }
        TokenKind::StructKw | TokenKind::ModKw | TokenKind::TraitKw | TokenKind::EnumKw => None,
        TokenKind::ValKw | TokenKind::VarKw => match owner {
            Some(NodeRef::BindingStmt(_) | NodeRef::BindingCondition(_)) => Some(NameRole::Pattern),
            _ => None,
        },
        TokenKind::ImplKw | TokenKind::WhereKw | TokenKind::Arrow => Some(NameRole::Type),
        TokenKind::ForKw if matches!(owner, Some(NodeRef::ImplBlock(_))) => Some(NameRole::Type),
        TokenKind::ForKw => Some(NameRole::Pattern),
        TokenKind::IfKw if matches!(owner, Some(NodeRef::MatchArm(_))) => {
            Some(NameRole::Expression)
        }
        TokenKind::IfKw | TokenKind::WhileKw => Some(NameRole::Condition),
        TokenKind::InKw | TokenKind::MatchKw | TokenKind::FatArrow | TokenKind::ReturnKw => {
            Some(NameRole::Expression)
        }
        TokenKind::BreakKw => matches!(enclosing_loop(nodes), Some(NodeRef::LoopExpr(_)))
            .then_some(NameRole::Expression),
        TokenKind::ElseKw => {
            matches!(owner, Some(NodeRef::IfExpr(_))).then_some(NameRole::Keywords(&["if"]))
        }
        TokenKind::AsKw if matches!(owner, Some(NodeRef::QualifiedType(_))) => {
            Some(NameRole::Bound)
        }
        TokenKind::AsKw => Some(NameRole::Type),
        TokenKind::Eq => Some(match owner {
            Some(
                NodeRef::TypeAlias(_)
                | NodeRef::AssociatedType(_)
                | NodeRef::AssociatedTypeBinding(_),
            ) => NameRole::Type,
            _ => NameRole::Expression,
        }),
        TokenKind::Colon => Some(match owner {
            Some(
                NodeRef::GenericParam(_)
                | NodeRef::WherePredicate(_)
                | NodeRef::TraitDef(_)
                | NodeRef::NativeTypeDef(_)
                | NodeRef::AssociatedType(_)
                | NodeRef::TypeAlias(_),
            ) => NameRole::Bound,
            Some(NodeRef::FieldInit(_) | NodeRef::CollectionEntry(_)) => NameRole::Expression,
            Some(NodeRef::PatternField(_)) => NameRole::Pattern,
            _ => NameRole::Type,
        }),
        TokenKind::Plus if matches!(owner, Some(NodeRef::TraitBoundList(_))) => {
            Some(NameRole::Bound)
        }
        TokenKind::LParen | TokenKind::Comma | TokenKind::LBracket | TokenKind::Lt => match owner {
            Some(NodeRef::ParamList(_)) => (token == TokenKind::LParen
                && matches!(nodes.iter().rev().nth(1), Some(NodeRef::MethodDef(_))))
            .then_some(NameRole::Keywords(&["self"])),
            Some(NodeRef::FieldList(_)) => Some(field_start(nodes, false)),
            Some(
                NodeRef::VariantList(_)
                | NodeRef::NamedPayload(_)
                | NodeRef::GenericParamList(_)
                | NodeRef::ClosureParamList(_),
            ) => None,
            Some(
                NodeRef::Type(_)
                | NodeRef::TuplePayload(_)
                | NodeRef::GenericArgList(_)
                | NodeRef::CallableTrait(_)
                | NodeRef::QualifiedType(_)
                | NodeRef::WhereClause(_),
            ) => Some(NameRole::Type),
            Some(NodeRef::MatchArmList(_) | NodeRef::Pattern(_)) => Some(NameRole::Pattern),
            _ => Some(NameRole::Expression),
        },
        TokenKind::Semi
            if matches!(
                owner,
                Some(NodeRef::ArrayExpr(_) | NodeRef::CollectionExpr(_))
            ) =>
        {
            Some(NameRole::Expression)
        }
        TokenKind::LBrace | TokenKind::Semi => return Ok(body_start(nodes)),
        TokenKind::RBracket if matches!(owner, Some(NodeRef::Attribute(_))) => {
            if matches!(container(nodes), Some(NodeRef::BlockExpr(_))) {
                Some(NameRole::Keywords(&["async", "fn"]))
            } else {
                return Ok(body_start(nodes));
            }
        }
        TokenKind::Pipe if matches!(owner, Some(NodeRef::ClosureParamList(_))) => {
            let start = owner.unwrap().body_span().start;
            (previous.span().start != start).then_some(NameRole::Expression)
        }
        TokenKind::Pipe | TokenKind::DotDot | TokenKind::DotDotEq
            if matches!(owner, Some(NodeRef::Pattern(_))) =>
        {
            Some(NameRole::Pattern)
        }
        _ if matches!(
            owner,
            Some(
                NodeRef::BinaryExpr(_)
                    | NodeRef::PrefixExpr(_)
                    | NodeRef::AssignStmt(_)
                    | NodeRef::StructUpdateBase(_)
                    | NodeRef::RangeExpr(_)
                    | NodeRef::ClosureExpr(_)
            )
        ) =>
        {
            Some(NameRole::Expression)
        }
        _ => {
            return Ok(continuation(
                nodes,
                previous.span().end,
                token,
                cursor.following.clone(),
            ));
        }
    };
    Ok(role.map(SiteKind::Names))
}

fn visibility_scope(
    cursor: &Cursor<'_>,
    mut index: usize,
    close: bool,
    cancel: &CancellationToken,
) -> Result<bool, Cancelled> {
    if close {
        let Some((scope, token)) = previous_token(cursor.body, index, cancel)? else {
            return Ok(false);
        };
        if !matches!(
            token.lexical_kind(),
            TokenKind::SuperKw | TokenKind::CrateKw
        ) {
            return Ok(false);
        }
        let Some((open, token)) = previous_token(cursor.body, scope, cancel)? else {
            return Ok(false);
        };
        if token.lexical_kind() != TokenKind::LParen {
            return Ok(false);
        }
        index = open;
    }
    Ok(previous_token(cursor.body, index, cancel)?
        .is_some_and(|(_, t)| t.lexical_kind() == TokenKind::PubKw))
}

fn container<'a>(nodes: &[NodeRef<'a>]) -> Option<NodeRef<'a>> {
    nodes.iter().rev().copied().find(|node| {
        matches!(
            node,
            NodeRef::ModuleBody(_)
                | NodeRef::BlockExpr(_)
                | NodeRef::FieldList(_)
                | NodeRef::TraitDef(_)
                | NodeRef::ImplBlock(_)
                | NodeRef::MatchArmList(_)
                | NodeRef::VariantList(_)
                | NodeRef::NamedPayload(_)
        )
    })
}

fn field_start(nodes: &[NodeRef<'_>], after_visibility: bool) -> NameRole {
    let value = nodes.iter().rev().any(
        |node| matches!(node, NodeRef::StructDef(item) if item.value_modifier_span().is_some()),
    );
    match (value, after_visibility) {
        (true, false) => NameRole::Keywords(&["pub", "val"]),
        (true, true) => NameRole::Keywords(&["val"]),
        (false, false) => NameRole::Keywords(&["pub", "val", "var"]),
        (false, true) => BINDING,
    }
}

fn after_visibility(nodes: &[NodeRef<'_>], at: usize) -> Option<NameRole> {
    match container(nodes)? {
        NodeRef::FieldList(_) => Some(field_start(nodes, true)),
        NodeRef::ImplBlock(implementation) if implementation.trait_ref().is_none() => {
            Some(NameRole::Keywords(&["async", "const", "fn", "native"]))
        }
        NodeRef::TraitDef(item) if item.name().is_some_and(|name| name.body_span().end <= at) => {
            None
        }
        NodeRef::ModuleBody(_) | NodeRef::TraitDef(_) => Some(NameRole::Keywords(&[
            "async", "const", "enum", "fn", "host", "mod", "native", "static", "struct", "trait",
            "type", "use", "value",
        ])),
        _ => None,
    }
}

fn body_start<'a>(nodes: &[NodeRef<'a>]) -> Option<SiteKind<'a>> {
    let role = match container(nodes)? {
        NodeRef::ModuleBody(_) => MODULE,
        NodeRef::BlockExpr(_) => NameRole::Statement,
        NodeRef::FieldList(_) => field_start(nodes, false),
        NodeRef::MatchArmList(_) => NameRole::Pattern,
        NodeRef::TraitDef(_) => TRAIT,
        NodeRef::ImplBlock(implementation) if implementation.trait_ref().is_some() => {
            return Some(SiteKind::ImplMember(implementation));
        }
        NodeRef::ImplBlock(_) => IMPL,
        _ => return None,
    };
    Some(SiteKind::Names(role))
}

/// Recovery can end several nodes at the same byte. An inner delimiter
/// cannot finish a surrounding operand, pattern or signature.
fn can_leave(node: NodeRef<'_>) -> bool {
    match node {
        NodeRef::CallExpr(it) => it.data().close.as_ref().is_some(),
        NodeRef::ParenExpr(it) => it.data().close.as_ref().is_some(),
        NodeRef::TupleExpr(it) => it.data().close.as_ref().is_some(),
        NodeRef::IndexExpr(it) => it.data().close.as_ref().is_some(),
        NodeRef::ArrayExpr(it) => it.data().close.as_ref().is_some(),
        NodeRef::CollectionExpr(it) => it.data().close.as_ref().is_some(),
        NodeRef::FieldInitList(it) => it.data().close.as_ref().is_some(),
        NodeRef::MatchArmList(it) => it.data().close.as_ref().is_some(),
        NodeRef::GenericArgList(it) => it.data().close.as_ref().is_some(),
        NodeRef::GenericParamList(it) => it.data().close.as_ref().is_some(),
        NodeRef::ParamList(it) => it.data().close.as_ref().is_some(),
        NodeRef::IfExpr(it) => it.then_branch().is_some(),
        NodeRef::WhileExpr(it) => it.body().is_some(),
        NodeRef::MatchExpr(it) => it.arms().data().close.as_ref().is_some(),
        NodeRef::Pattern(pattern) => match pattern.data() {
            Pattern::Grouped(it) => it.close.as_ref().is_some(),
            Pattern::Tuple(it) => it.close.as_ref().is_some(),
            Pattern::TupleStruct(it) => it.close.as_ref().is_some(),
            Pattern::Struct(it) => it.close.as_ref().is_some(),
            _ => true,
        },
        _ => true,
    }
}

/// Completions after an operand or declaration head apply only at its
/// actual last token. An unfinished nested call cannot complete its owner.
fn continuation<'a>(
    nodes: &[NodeRef<'a>],
    end: usize,
    token: TokenKind,
    following: Option<TokenKind>,
) -> Option<SiteKind<'a>> {
    let mut operand = false;
    let mut after_if = false;
    let mut next_statement = false;
    for (index, &node) in nodes.iter().enumerate().rev() {
        let parent = &nodes[..index];
        if !can_leave(node) {
            break;
        }
        let role = match node {
            NodeRef::QualifiedType(ty)
                if ty.receiver().is_some_and(|t| t.body_span().end == end) =>
            {
                AS
            }
            NodeRef::ParamList(_) if token == TokenKind::RParen && node.body_span().end == end => {
                WHERE
            }
            NodeRef::GenericParamList(_)
                if token == TokenKind::Gt && node.body_span().end == end =>
            {
                match parent.last() {
                    Some(NodeRef::ImplBlock(_)) => NameRole::Type,
                    Some(NodeRef::FnDef(_) | NodeRef::MethodDef(_)) => return None,
                    _ => WHERE,
                }
            }
            NodeRef::FnDef(item)
                if item.return_type().is_some_and(|t| t.body_span().end == end) =>
            {
                WHERE
            }
            NodeRef::MethodDef(item)
                if item.return_type().is_some_and(|t| t.body_span().end == end) =>
            {
                WHERE
            }
            NodeRef::TypeAlias(item)
                if item.ty().is_some_and(|t| t.body_span().end == end)
                    && item
                        .where_clause()
                        .is_none_or(|clause| clause.body_span().start >= end) =>
            {
                WHERE
            }
            NodeRef::AssociatedType(item)
                if item.ty().is_some_and(|t| t.body_span().end == end) =>
            {
                WHERE
            }
            NodeRef::TraitBoundList(_)
                if node.body_span().end == end
                    && matches!(
                        parent.last(),
                        Some(
                            NodeRef::TraitDef(_)
                                | NodeRef::NativeTypeDef(_)
                                | NodeRef::AssociatedType(_)
                        )
                    ) =>
            {
                WHERE
            }
            NodeRef::ImplBlock(item)
                if item.trait_ref().is_some_and(|t| t.body_span().end == end) =>
            {
                NameRole::Keywords(&["for"])
            }
            NodeRef::ImplBlock(item)
                if item.target_type().is_some_and(|t| t.body_span().end == end) =>
            {
                if item.trait_ref().is_none()
                    && item.target_type().is_some_and(|ty| {
                        matches!(ty.view(), TypeView::Named(_) | TypeView::Applied(_))
                    })
                {
                    NameRole::Keywords(&["for", "where"])
                } else {
                    WHERE
                }
            }
            NodeRef::TypeAlias(_)
            | NodeRef::AssociatedType(_)
            | NodeRef::TraitDef(_)
            | NodeRef::NativeTypeDef(_)
            | NodeRef::StructDef(_)
            | NodeRef::EnumDef(_)
                if node
                    .declaration_name()
                    .is_some_and(|t| t.body_span().end == end) =>
            {
                WHERE
            }
            NodeRef::ForExpr(expr) if expr.pattern().is_some_and(|p| p.body_span().end == end) => {
                if following == Some(TokenKind::InKw) {
                    return None;
                }
                NameRole::Keywords(&["in"])
            }
            NodeRef::ForExpr(expr) if expr.body().is_none() => break,
            NodeRef::MatchArm(arm) if arm.pattern().is_some_and(|p| p.body_span().end == end) => {
                if following == Some(TokenKind::IfKw) {
                    return None;
                }
                NameRole::Keywords(&["if"])
            }
            NodeRef::BindingStmt(binding)
                if binding
                    .initializer()
                    .is_some_and(|expr| expr.body_span().end == end) =>
            {
                if following == Some(TokenKind::ElseKw) {
                    AS
                } else {
                    NameRole::Keywords(&["as", "else"])
                }
            }
            NodeRef::IfExpr(expr)
                if expr
                    .then_branch()
                    .is_some_and(|block| block.body_span().end == end) =>
            {
                if following == Some(TokenKind::ElseKw) {
                    return None;
                }
                after_if = true;
                next_statement = true;
                continue;
            }
            NodeRef::BlockExpr(block)
                if token == TokenKind::RBrace
                    && node.body_span().end == end
                    && block.data().close.as_ref().is_some()
                    && !next_statement =>
            {
                if matches!(
                    parent.last(),
                    Some(NodeRef::FnDef(_) | NodeRef::MethodDef(_))
                ) {
                    return body_start(&parent[..parent.len() - 1]);
                }
                next_statement = true;
                continue;
            }
            NodeRef::FieldList(_)
            | NodeRef::VariantList(_)
            | NodeRef::TraitDef(_)
            | NodeRef::ImplBlock(_)
            | NodeRef::ModuleBody(_)
                if token == TokenKind::RBrace && !next_statement && !operand =>
            {
                return body_start(parent);
            }
            // A closing RHS block does not terminate its enclosing assignment.
            NodeRef::AssignStmt(_) if next_statement => {
                operand = true;
                break;
            }
            NodeRef::BlockExpr(_) if next_statement => {
                if after_if {
                    NameRole::AfterIf
                } else {
                    NameRole::Statement
                }
            }
            NodeRef::BlockExpr(_) | NodeRef::MatchArm(_) | NodeRef::BindingStmt(_) => break,
            _ if node.expression().is_some() => {
                operand = true;
                next_statement = token == TokenKind::RBrace
                    && matches!(
                        node,
                        NodeRef::IfExpr(_)
                            | NodeRef::ForExpr(_)
                            | NodeRef::WhileExpr(_)
                            | NodeRef::LoopExpr(_)
                            | NodeRef::MatchExpr(_)
                    );
                continue;
            }
            _ => continue,
        };
        return Some(SiteKind::Names(role));
    }
    if after_if {
        Some(SiteKind::Names(NameRole::Keywords(&["else"])))
    } else {
        operand.then_some(SiteKind::Names(AS))
    }
}
