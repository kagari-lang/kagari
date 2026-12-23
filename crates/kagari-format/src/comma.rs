//! Trailing comma policy over authored grammar roles.

use kagari_base::span::Span;
use kagari_syntax::{
    ast::{
        expr::{ArrayContents, CollectionContents, Pattern, PositionalPattern, StructEntry},
        site::{Required, SeparatedList},
        ty::TypeSyntax,
        visit::{ElementRef, LexicalToken, NodeRef},
    },
    token::TokenKind,
};

/// One nonempty list with grammar-neutral final punctuation.
pub(crate) struct OptionalFinal {
    pub open: Span,
    pub close: Span,
    pub written: Option<Span>,
}

/// Classifies a complete node, using its own direct grammar elements for token
/// spans. Callers establish that the formatted syntax is free of recovery.
pub(crate) fn role(node: NodeRef<'_>, direct: &[ElementRef<'_>]) -> Option<OptionalFinal> {
    let parens = |written| (TokenKind::LParen, TokenKind::RParen, written);
    let braces = |written| (TokenKind::LBrace, TokenKind::RBrace, written);
    let brackets = |written| (TokenKind::LBracket, TokenKind::RBracket, written);
    let (open_kind, close_kind, written) = match node {
        NodeRef::CallExpr(call) => parens(last_comma(&call.data().arguments)?),
        NodeRef::ParamList(params) => parens(last_comma(&params.data().parameters)?),
        NodeRef::CallableTrait(callable) => parens(last_comma(&callable.data().inputs)?),
        NodeRef::GenericParamList(params) => (
            TokenKind::Lt,
            TokenKind::Gt,
            last_comma(&params.data().parameters)?,
        ),
        NodeRef::ClosureParamList(params) => (
            TokenKind::Pipe,
            TokenKind::Pipe,
            last_comma(&params.data().parameters)?,
        ),
        NodeRef::Type(ty) => match ty.data() {
            TypeSyntax::Function(function) => parens(last_comma(&function.parameters)?),
            TypeSyntax::Tuple(tuple) if tuple.elements.entries.len() > 1 => {
                parens(last_comma(&tuple.elements)?)
            }
            _ => return None,
        },
        NodeRef::FieldList(fields) => braces(last_comma(&fields.data().fields)?),
        NodeRef::NamedPayload(payload) => braces(last_comma(&payload.data().fields)?),
        NodeRef::VariantList(variants) => braces(last_comma(&variants.data().variants)?),
        NodeRef::TuplePayload(payload) => parens(last_comma(&payload.data().types)?),
        NodeRef::FieldInitList(fields) => {
            let entries = &fields.data().entries;
            let entry = entries.entries.last()?.element.as_ref()?;
            if matches!(entry, StructEntry::Update(_)) {
                return None;
            }
            braces(last_comma(entries)?)
        }
        NodeRef::ArrayExpr(array) => {
            let ArrayContents::List(elements) = &array.data().contents else {
                return None;
            };
            brackets(last_comma(elements)?)
        }
        NodeRef::CollectionExpr(collection) => brackets(match &collection.data().contents {
            CollectionContents::Items(ArrayContents::List(elements)) => last_comma(elements)?,
            CollectionContents::Entries(entries) => last_comma(entries)?,
            CollectionContents::Items(ArrayContents::Repeat { .. }) => return None,
        }),
        NodeRef::TupleExpr(tuple) if tuple.data().elements.entries.len() > 1 => {
            parens(last_comma(&tuple.data().elements)?)
        }
        NodeRef::Pattern(pattern) => match pattern.data() {
            Pattern::Tuple(tuple)
                if tuple.elements.entries.len() > 1
                    || matches!(
                        tuple.elements.entries.first()?.element.as_ref()?,
                        PositionalPattern::Rest(_)
                    ) =>
            {
                parens(last_comma(&tuple.elements)?)
            }
            Pattern::TupleStruct(tuple) => parens(last_comma(&tuple.elements)?),
            Pattern::Struct(structure) => braces(match &structure.rest {
                Some(rest) => rest.comma.is_some(),
                None => last_comma(&structure.fields)?,
            }),
            _ => return None,
        },
        NodeRef::UseTreeList(imports) => braces(last_comma(&imports.data().trees)?),
        NodeRef::MatchArmList(arms) => braces(last_comma(&arms.data().arms)?),
        _ => return None,
    };

    let mut tokens = direct
        .iter()
        .copied()
        .filter_map(direct_token)
        .filter(|token| !token.lexical_kind().is_trivia());
    let open = tokens
        .find(|token| token.lexical_kind() == open_kind)?
        .span();
    let close = tokens
        .rfind(|token| token.lexical_kind() == close_kind)?
        .span();
    let written = if written {
        let comma = tokens.next_back()?;
        if comma.lexical_kind() != TokenKind::Comma {
            return None;
        }
        Some(comma.span())
    } else {
        None
    };
    Some(OptionalFinal {
        open,
        close,
        written,
    })
}

fn direct_token(element: ElementRef<'_>) -> Option<LexicalToken<'_>> {
    match element {
        ElementRef::Token(token) => Some(token),
        _ => None,
    }
}

fn last_comma<T>(list: &SeparatedList<T>) -> Option<bool> {
    let final_entry = list.entries.last()?;
    final_entry.element.as_ref()?;
    match &final_entry.separator {
        Some(Required::Present(_)) => Some(true),
        Some(Required::Missing { .. }) => None,
        None => Some(false),
    }
}
