//! Typed grammar visitors produce layout documents; width belongs to the printer.

mod postfix;

use crate::{
    comma::{self, OptionalFinal},
    comments::{Attachment, Comments, classify, has_blank_line, is_comment},
    layout::Doc,
};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_syntax::{
    ast::{
        borrow::AstNode,
        views::{ExprView, TypeView},
        visit::{ElementRef, LexicalToken, NodeRef},
    },
    kind::SyntaxKind,
};
use std::mem;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Context {
    Ordinary,
    Source,
    Block,
    InlineModule,
    MemberList,
    UseGroup,
    StructFields,
    BracedValue,
    Pattern,
    Generic,
    Qualified,
    Callable,
    Index,
    Attribute,
    AttributeArgs,
    Prefix,
    Closure,
    ClosureParams,
    Binary,
    Assignment,
    Where,
}

impl Context {
    fn of(node: NodeRef<'_>) -> Self {
        match node {
            NodeRef::ModuleBody(body) if body.data().open.is_none() => Self::Source,
            NodeRef::ModuleBody(_) => Self::InlineModule,
            NodeRef::BlockExpr(_) | NodeRef::TraitDef(_) | NodeRef::ImplBlock(_) => Self::Block,
            NodeRef::NamedPayload(_)
            | NodeRef::FieldList(_)
            | NodeRef::VariantList(_)
            | NodeRef::MatchArmList(_) => Self::MemberList,
            NodeRef::UseTreeList(_) => Self::UseGroup,
            NodeRef::FieldInitList(_) => Self::StructFields,
            NodeRef::AsyncBlockExpr(_)
            | NodeRef::IfExpr(_)
            | NodeRef::LoopExpr(_)
            | NodeRef::WhileExpr(_)
            | NodeRef::ForExpr(_)
            | NodeRef::MatchExpr(_)
            | NodeRef::StructExpr(_) => Self::BracedValue,
            NodeRef::Pattern(_) => Self::Pattern,
            NodeRef::GenericArgList(_) | NodeRef::GenericParamList(_) => Self::Generic,
            NodeRef::QualifiedType(_) => Self::Qualified,
            NodeRef::Type(ty) => match ty.view() {
                TypeView::Qualified(_) => Self::Qualified,
                TypeView::Function(_) => Self::Callable,
                _ => Self::Ordinary,
            },
            NodeRef::FnDef(_)
            | NodeRef::MethodDef(_)
            | NodeRef::CallExpr(_)
            | NodeRef::Variant(_) => Self::Callable,
            NodeRef::IndexExpr(_) => Self::Index,
            NodeRef::Attribute(_) => Self::Attribute,
            NodeRef::AttributeArgs(_) => Self::AttributeArgs,
            NodeRef::PrefixExpr(_) => Self::Prefix,
            NodeRef::ClosureExpr(_) => Self::Closure,
            NodeRef::ClosureParamList(_) => Self::ClosureParams,
            NodeRef::BinaryExpr(_) => Self::Binary,
            NodeRef::WhereClause(_) => Self::Where,
            NodeRef::AssignStmt(_)
            | NodeRef::BindingStmt(_)
            | NodeRef::ConstDef(_)
            | NodeRef::StaticDef(_) => Self::Assignment,
            _ => Self::Ordinary,
        }
    }

    fn angles(self) -> bool {
        matches!(self, Self::Generic | Self::Qualified)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PieceKind {
    Token(SyntaxKind),
    Operator(SyntaxKind),
    Comment(Attachment),
    Node(Context),
    Attribute,
    SeparatedSiblingStart,
    CompactSiblingStart { previous: usize, next: usize },
    HuggedArgument,
    ModuleDocEnd,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CompactItem {
    Use,
    Const,
    Static,
    Type,
}

fn compact_item(node: NodeRef<'_>) -> Option<CompactItem> {
    match node {
        NodeRef::UseDecl(_) => Some(CompactItem::Use),
        NodeRef::ConstDef(_) => Some(CompactItem::Const),
        NodeRef::StaticDef(_) => Some(CompactItem::Static),
        NodeRef::TypeAlias(_) => Some(CompactItem::Type),
        _ => None,
    }
}

struct Piece<'a> {
    doc: Doc<'a>,
    first: LexicalToken<'a>,
    last: LexicalToken<'a>,
    kind: PieceKind,
}

impl<'a> Piece<'a> {
    fn take_doc(&mut self) -> Doc<'a> {
        mem::replace(&mut self.doc, Doc::text(""))
    }

    fn attachment(&self, edge: LexicalToken<'_>, comments: &Comments) -> Option<Attachment> {
        if let PieceKind::Comment(attachment) = self.kind {
            Some(attachment)
        } else if is_comment(edge.kind()) {
            comments.attachment(&edge)
        } else {
            None
        }
    }
}

pub(crate) fn document<'a>(
    root: NodeRef<'a>,
    comments: &Comments,
    cancel: &CancellationToken,
) -> Result<Doc<'a>, Cancelled> {
    Ok(node(root, comments, cancel)?.map_or(Doc::text(""), |piece| piece.doc))
}

pub(crate) fn fragment<'a>(
    owner: NodeRef<'a>,
    elements: &[ElementRef<'a>],
    comments: &Comments,
    cancel: &CancellationToken,
) -> Result<Doc<'a>, Cancelled> {
    let mut pieces = pieces(owner, elements, comments, cancel)?;
    sequence(
        &mut pieces,
        Context::of(owner),
        owner.source().text(),
        comments,
        true,
        cancel,
    )
}

fn node<'a>(
    root: NodeRef<'a>,
    comments: &Comments,
    cancel: &CancellationToken,
) -> Result<Option<Piece<'a>>, Cancelled> {
    cancel.check()?;
    let context = Context::of(root);
    // Complete literal spelling bypasses discretionary layout, including hole boundaries.
    if let NodeRef::InterpolatedString(string) = root {
        return Ok(Some(Piece {
            doc: Doc::text(string.source_text()),
            first: root.first_token().expect("string opening delimiter"),
            last: root.last_token().expect("string closing delimiter"),
            kind: PieceKind::Node(context),
        }));
    }
    if let Some(chain) = postfix::chain(root, comments, cancel)? {
        return Ok(Some(chain));
    }
    let mut elements = root.elements();
    if let NodeRef::BinaryExpr(binary) = root
        && let Some(operator) = binary.operator()
    {
        let mut run = Vec::new();
        binary_elements(&elements, operator.precedence(), &mut run, cancel)?;
        elements = run;
    }
    let mut pieces = pieces(root, &elements, comments, cancel)?;
    prepare_list(root, &elements, &mut pieces);
    let Some(first) = pieces.first().map(|piece| piece.first) else {
        return Ok(None);
    };
    let last = pieces.last().expect("nonempty pieces").last;
    let source = root.source().text();
    let doc = if matches!(
        context,
        Context::Binary | Context::Assignment | Context::Where
    ) {
        continuation(&mut pieces, context, source, comments, cancel)?
    } else {
        sequence(&mut pieces, context, source, comments, true, cancel)?
    };
    let kind = if matches!(root, NodeRef::Attribute(_)) {
        PieceKind::Attribute
    } else {
        PieceKind::Node(context)
    };
    Ok(Some(Piece {
        first,
        last,
        kind,
        doc,
    }))
}

fn pieces<'a>(
    root: NodeRef<'a>,
    elements: &[ElementRef<'a>],
    comments: &Comments,
    cancel: &CancellationToken,
) -> Result<Vec<Piece<'a>>, Cancelled> {
    let mut pieces = Vec::new();
    let mut previous_declaration = None;
    for &element in elements {
        cancel.check()?;
        match element {
            ElementRef::Node(child) => {
                if let Some(piece) = node(child, comments, cancel)? {
                    pieces.push(piece);
                    if declaration_child(root, child) {
                        let compact = if let Some(family) = compact_item(child)
                            && matches!(root, NodeRef::ModuleBody(_))
                        {
                            pieces
                                .last()
                                .expect("just pushed an item")
                                .doc
                                .fixed_width(cancel)?
                                .map(|width| (family, width))
                        } else {
                            None
                        };
                        mark_declaration_boundary(
                            root,
                            &mut pieces,
                            previous_declaration,
                            child,
                            compact,
                            comments,
                        );
                        previous_declaration = Some((child, compact));
                    }
                }
            }
            ElementRef::Token(token) => {
                if matches!(token.kind(), SyntaxKind::Whitespace | SyntaxKind::Eof) {
                    continue;
                }
                let kind = if is_comment(token.kind()) {
                    comments
                        .attachment(&token)
                        .map_or(PieceKind::Token(token.kind()), PieceKind::Comment)
                } else {
                    PieceKind::Token(token.kind())
                };
                let doc = if let PieceKind::Comment(attachment) = kind {
                    comment_doc(token, attachment)
                } else {
                    Doc::text(token.text())
                };
                pieces.push(Piece {
                    doc,
                    first: token,
                    last: token,
                    kind,
                });
            }
            ElementRef::Operator(operator) => pieces.push(Piece {
                doc: Doc::text(operator.text()),
                first: operator.first_token(),
                last: operator.last_token(),
                kind: PieceKind::Operator(operator.kind()),
            }),
            ElementRef::Missing { .. } => unreachable!("formatter rejects malformed source"),
        }
    }
    Ok(pieces)
}

fn binary_elements<'a>(
    elements: &[ElementRef<'a>],
    precedence: u8,
    run: &mut Vec<ElementRef<'a>>,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    for &element in elements {
        cancel.check()?;
        if let ElementRef::Node(NodeRef::BinaryExpr(binary)) = element
            && binary
                .operator()
                .is_some_and(|operator| operator.precedence() == precedence)
        {
            binary_elements(
                &NodeRef::BinaryExpr(binary).elements(),
                precedence,
                run,
                cancel,
            )?;
        } else {
            run.push(element);
        }
    }
    Ok(())
}

fn continuation<'a>(
    pieces: &mut [Piece<'a>],
    owner: Context,
    source: &str,
    comments: &Comments,
    cancel: &CancellationToken,
) -> Result<Doc<'a>, Cancelled> {
    if owner == Context::Assignment
        && let Some(last_attribute) = pieces
            .iter()
            .rposition(|piece| piece.kind == PieceKind::Attribute)
        && last_attribute + 1 < pieces.len()
    {
        let (attributes, assignment) = pieces.split_at_mut(last_attribute + 1);
        let between = separator(
            attributes.last().expect("retained attribute"),
            &assignment[0],
            owner,
            false,
            comments,
        );
        let attributes = sequence(attributes, owner, source, comments, false, cancel)?;
        let assignment = continuation(assignment, owner, source, comments, cancel)?;
        return Ok(Doc::Concat(vec![attributes, between, assignment]));
    }
    let Some(operator) = pieces.iter().position(|piece| {
        matches!(piece.kind, PieceKind::Operator(_))
            || owner == Context::Assignment && piece.kind == PieceKind::Token(SyntaxKind::Eq)
            || owner == Context::Where && piece.kind == PieceKind::Token(SyntaxKind::WhereKw)
    }) else {
        return sequence(pieces, owner, source, comments, true, cancel);
    };
    let Some(first) = pieces.get(operator + 1) else {
        return sequence(pieces, owner, source, comments, true, cancel);
    };
    let braced = owner == Context::Assignment
        && matches!(
            first.kind,
            PieceKind::Node(Context::Block | Context::BracedValue | Context::Closure)
        );
    let separator = if braced {
        Doc::text(" ")
    } else {
        separator(&pieces[operator], first, owner, false, comments)
    };
    let (head, rhs) = pieces.split_at_mut(operator + 1);
    let first = sequence(head, owner, source, comments, false, cancel)?;
    let tail = sequence(rhs, owner, source, comments, false, cancel)?;
    let continued = Doc::Concat(vec![separator, tail]);
    let continued = if braced {
        continued
    } else {
        continued.indent()
    };
    Doc::Concat(vec![first, continued]).group(cancel)
}

fn mark_declaration_boundary(
    owner: NodeRef<'_>,
    pieces: &mut [Piece<'_>],
    previous: Option<(NodeRef<'_>, Option<(CompactItem, usize)>)>,
    child: NodeRef<'_>,
    compact: Option<(CompactItem, usize)>,
    comments: &Comments,
) {
    let (item, prefix) = pieces.split_last_mut().expect("just pushed a declaration");
    if let Some((previous, previous_compact)) = previous {
        let module = matches!(owner, NodeRef::ModuleBody(_));
        let beside_method =
            matches!(previous, NodeRef::MethodDef(_)) || matches!(child, NodeRef::MethodDef(_));
        // Attributes belong to the item; leading comments precede it in the list.
        let first_comment = prefix
            .iter_mut()
            .rev()
            .take_while(|p| {
                if module || beside_method {
                    p.attachment(p.first, comments) == Some(Attachment::Leading)
                } else {
                    p.first.kind() == SyntaxKind::LineComment
                        && p.first.text().starts_with("///")
                        && p.attachment(p.first, comments) == Some(Attachment::Leading)
                }
            })
            .last();
        if let Some(first) = first_comment {
            first.kind = PieceKind::SeparatedSiblingStart;
        } else if let (Some((family, previous)), Some((next_family, next))) =
            (previous_compact, compact)
            && family == next_family
        {
            item.kind = PieceKind::CompactSiblingStart { previous, next };
        } else if module || beside_method {
            item.kind = PieceKind::SeparatedSiblingStart;
        }
    } else if matches!(owner, NodeRef::ModuleBody(_)) {
        // Module docs belong to the initial trivia, after the opening brace if inline.
        if let Some(last_doc) = prefix.iter_mut().rev().find(|p| {
            p.first.kind() == SyntaxKind::LineComment && p.first.text().starts_with("//!")
        }) {
            last_doc.kind = PieceKind::ModuleDocEnd;
        }
    }
}

fn prepare_list<'a>(root: NodeRef<'a>, direct: &[ElementRef<'a>], pieces: &mut Vec<Piece<'a>>) {
    if let NodeRef::CallExpr(call) = root
        && let Some(argument) = call.args().last()
        && (call.data().arguments.entries.len() == 1
            || matches!(argument, ExprView::ClosureExpr(_)))
        && can_hug_argument(argument)
        && !pieces
            .iter()
            .any(|piece| matches!(piece.kind, PieceKind::Comment(_)))
        && let Some(tail) = pieces.iter_mut().find(|piece| {
            let span = argument.body_span();
            span.start == piece.first.span().start && span.end == piece.last.span().end
        })
    {
        tail.kind = PieceKind::HuggedArgument;
        tail.doc = Doc::Hug(Box::new(tail.take_doc()));
    }
    if let Some(optional) = comma::role(root, direct) {
        format_final_comma(pieces, optional, root.source().text());
    }
}

fn can_hug_argument(argument: ExprView<'_>) -> bool {
    match argument {
        ExprView::ClosureExpr(closure) => closure
            .body()
            .is_some_and(|body| matches!(body, ExprView::BlockExpr(_)) && can_hug_argument(body)),
        ExprView::BlockExpr(block) => {
            block.statements().next().is_some() || block.tail_expr().is_some()
        }
        ExprView::StructExpr(structure) => {
            structure.field_list().fields().next().is_some()
                || structure.field_list().update_base().is_some()
        }
        _ => false,
    }
}

fn format_final_comma(pieces: &mut Vec<Piece<'_>>, optional: OptionalFinal, source: &str) {
    if let Some(written) = optional.written
        && let Some(index) = pieces
            .iter()
            .position(|piece| piece.first.span() == written)
    {
        pieces.remove(index);
        if pieces
            .get(index)
            .is_some_and(|piece| matches!(piece.kind, PieceKind::Comment(_)))
        {
            let previous = index.checked_sub(1).map(|previous| pieces[previous].last);
            let next = pieces.get(index + 1).map(|piece| piece.first);
            let token = pieces[index].first;
            let attachment = classify(previous, token, next, source);
            pieces[index].kind = PieceKind::Comment(attachment);
            pieces[index].doc = comment_doc(token, attachment);
        }
    }
    if let Some(last) = pieces.iter_mut().rfind(|piece| {
        optional.open.end <= piece.first.span().start
            && piece.last.span().end <= optional.close.start
            && !matches!(piece.kind, PieceKind::Comment(_))
    }) {
        let body = last.take_doc();
        last.doc = Doc::Concat(vec![body, Doc::IfBreak(",")]);
    }
}

fn comment_doc<'a>(token: LexicalToken<'a>, attachment: Attachment) -> Doc<'a> {
    if token.kind() == SyntaxKind::LineComment && attachment == Attachment::Trailing {
        Doc::LineSuffix(token.text())
    } else {
        Doc::text(token.text())
    }
}

pub(crate) fn declaration_child(owner: NodeRef<'_>, child: NodeRef<'_>) -> bool {
    match owner {
        NodeRef::ModuleBody(_) | NodeRef::FieldList(_) | NodeRef::VariantList(_) => true,
        NodeRef::TraitDef(_) | NodeRef::ImplBlock(_) => matches!(
            child,
            NodeRef::MethodDef(_) | NodeRef::AssociatedType(_) | NodeRef::ConstDef(_)
        ),
        _ => false,
    }
}

fn sequence<'a>(
    pieces: &mut [Piece<'a>],
    owner: Context,
    source: &str,
    comments: &Comments,
    grouped: bool,
    cancel: &CancellationToken,
) -> Result<Doc<'a>, Cancelled> {
    let mut docs = Vec::new();
    let mut index = 0;
    while index < pieces.len() {
        cancel.check()?;
        if index > 0 {
            let left = &pieces[index - 1];
            let right = &pieces[index];
            let before = left.last.kind();
            let after = right.first.kind();
            let authored_blank = matches!(
                owner,
                Context::Source | Context::InlineModule | Context::Block
            ) && (matches!(before, SyntaxKind::Semi | SyntaxKind::RBrace)
                || is_comment(before)
                || is_comment(after))
                && has_blank_line(
                    &source[left.last.span().end..right.first.span().start],
                    cancel,
                )?;
            docs.push(separator(left, right, owner, authored_blank, comments));
        }
        let kind = pieces[index].kind;
        if let Some(close) = closing(kind, owner)
            && let Some(end) = pieces[index + 1..]
                .iter()
                .position(|piece| piece.kind == PieceKind::Token(close))
                .map(|offset| offset + index + 1)
        {
            let brace = kind == PieceKind::Token(SyntaxKind::LBrace);
            let block = brace
                && !matches!(
                    owner,
                    Context::UseGroup | Context::StructFields | Context::Pattern
                );
            let edge = || {
                if block {
                    Doc::hard()
                } else {
                    Doc::soft(if brace && owner != Context::UseGroup {
                        " "
                    } else {
                        ""
                    })
                }
            };
            let mut group = vec![pieces[index].take_doc()];
            let inner = &mut pieces[index + 1..end];
            let hug_tail = inner
                .iter()
                .any(|piece| piece.kind == PieceKind::HuggedArgument);
            if !inner.is_empty() {
                let comment_at_end = inner
                    .last()
                    .is_some_and(|piece| piece.last.kind() == SyntaxKind::LineComment);
                if brace && matches!(owner, Context::Block | Context::StructFields) {
                    group.push(Doc::HugPoint);
                }
                let inner_doc = sequence(inner, owner, source, comments, false, cancel)?;
                let contents = Doc::Concat(vec![edge(), inner_doc]);
                group.push(if hug_tail {
                    Doc::IndentIfBreak(Box::new(contents))
                } else {
                    contents.indent()
                });
                group.push(if comment_at_end { Doc::hard() } else { edge() });
            }
            group.push(pieces[end].take_doc());
            docs.push(Doc::Concat(group).group_with_tail(hug_tail, cancel)?);
            index = end + 1;
            continue;
        }
        docs.push(pieces[index].take_doc());
        index += 1;
    }
    match docs.len() {
        0 => Ok(Doc::text("")),
        1 => Ok(docs.pop().expect("one layout node")),
        _ if grouped => Doc::Concat(docs).group(cancel),
        _ => Ok(Doc::Concat(docs)),
    }
}

fn closing(kind: PieceKind, owner: Context) -> Option<SyntaxKind> {
    match kind {
        PieceKind::Token(SyntaxKind::LParen) => Some(SyntaxKind::RParen),
        PieceKind::Token(SyntaxKind::LBracket) => Some(SyntaxKind::RBracket),
        PieceKind::Token(SyntaxKind::LBrace) => Some(SyntaxKind::RBrace),
        PieceKind::Token(SyntaxKind::Lt) if owner.angles() => Some(SyntaxKind::Gt),
        PieceKind::Token(SyntaxKind::Pipe) if owner == Context::ClosureParams => {
            Some(SyntaxKind::Pipe)
        }
        _ => None,
    }
}

fn separator(
    left: &Piece<'_>,
    right: &Piece<'_>,
    owner: Context,
    authored_blank: bool,
    comments: &Comments,
) -> Doc<'static> {
    let a = left.last.kind();
    let b = right.first.kind();
    if authored_blank
        || left.kind == PieceKind::ModuleDocEnd
        || right.kind == PieceKind::SeparatedSiblingStart
    {
        return Doc::BlankLine;
    }
    if let PieceKind::CompactSiblingStart { previous, next } = right.kind {
        return Doc::ItemLine { previous, next };
    }
    if a == SyntaxKind::LineComment {
        return Doc::hard();
    }
    if is_comment(b) {
        return match right.attachment(right.first, comments) {
            Some(Attachment::Trailing) if b == SyntaxKind::LineComment => Doc::text(""),
            Some(Attachment::Trailing) => Doc::text(" "),
            _ => Doc::hard(),
        };
    }
    if is_comment(a) {
        return if left.attachment(left.last, comments) == Some(Attachment::Trailing)
            && a == SyntaxKind::BlockComment
        {
            Doc::text(" ")
        } else {
            Doc::hard()
        };
    }
    if right.kind == PieceKind::Node(Context::AttributeArgs) {
        return Doc::text("");
    }
    if left.kind == PieceKind::Attribute {
        return Doc::hard();
    }
    if a == SyntaxKind::Arrow || b == SyntaxKind::Arrow {
        return Doc::text(" ");
    }
    if owner == Context::Where && a == SyntaxKind::WhereKw {
        return Doc::soft(" ");
    }
    if owner == Context::Source {
        return Doc::BlankLine;
    }
    if matches!(owner, Context::Block | Context::InlineModule)
        && matches!(a, SyntaxKind::Semi | SyntaxKind::RBrace)
    {
        return Doc::hard();
    }
    if a == SyntaxKind::Comma {
        return if owner == Context::MemberList {
            Doc::hard()
        } else {
            Doc::soft(" ")
        };
    }
    if matches!(
        b,
        SyntaxKind::Comma
            | SyntaxKind::Semi
            | SyntaxKind::Colon
            | SyntaxKind::RParen
            | SyntaxKind::RBracket
            | SyntaxKind::Question
            | SyntaxKind::Dot
            | SyntaxKind::ColonColon
    ) || matches!(
        a,
        SyntaxKind::Dot | SyntaxKind::ColonColon | SyntaxKind::Hash
    ) {
        return Doc::text("");
    }
    if matches!(a, SyntaxKind::LParen | SyntaxKind::LBracket) {
        return Doc::text("");
    }
    if owner.angles() && (a == SyntaxKind::Lt || b == SyntaxKind::Gt) {
        return Doc::text("");
    }
    if right.kind == PieceKind::Node(Context::Generic) {
        return Doc::text("");
    }
    if b == SyntaxKind::LParen
        && (a == SyntaxKind::PubKw
            || matches!(
                owner,
                Context::Callable | Context::Pattern | Context::AttributeArgs
            ))
    {
        return Doc::text("");
    }
    if b == SyntaxKind::LBracket && matches!(owner, Context::Index | Context::Attribute) {
        return Doc::text("");
    }
    if owner == Context::Prefix {
        return Doc::text("");
    }
    if owner == Context::Closure && (a == SyntaxKind::Pipe || b == SyntaxKind::Pipe) {
        return if right.kind == PieceKind::Token(SyntaxKind::Pipe) {
            Doc::text("")
        } else {
            Doc::text(" ")
        };
    }
    if matches!(a, SyntaxKind::DotDot | SyntaxKind::DotDotEq)
        || matches!(b, SyntaxKind::DotDot | SyntaxKind::DotDotEq)
    {
        return Doc::text("");
    }
    if matches!(owner, Context::Assignment | Context::Binary)
        && (matches!(left.kind, PieceKind::Operator(_))
            || owner == Context::Assignment && left.kind == PieceKind::Token(SyntaxKind::Eq))
    {
        return Doc::soft(" ");
    }
    Doc::text(" ")
}
