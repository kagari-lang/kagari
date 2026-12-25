use super::{Kind, Modifier, Style, Styles, intersects};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identifier::Keyword,
    span::Span,
};
use kagari_syntax::{
    ast::{
        borrow::Ast,
        misc::Name,
        visit::{LexicalToken, NodeRef},
    },
    token::TokenKind,
};

pub(super) fn headers(
    node: NodeRef<'_>,
    viewport: Span,
    cancel: &CancellationToken,
) -> Result<Styles, Cancelled> {
    let mut result = Styles::new();
    node.visit(&mut |node| {
        if cancel.check().is_err() || !intersects(node.body_span(), viewport) {
            return false;
        }
        if let NodeRef::StructDef(item) = node
            && let Some(span) = item.value_modifier_span()
        {
            result.insert((span.start, span.end), Style::new(Kind::Keyword));
        }
        if let Some((name, style)) = header(node) {
            let span = name.body_span();
            result.insert(
                (span.start, span.end),
                style.with(Modifier::Declaration, true),
            );
        }
        true
    });
    cancel.check()?;
    Ok(result)
}

fn header(node: NodeRef<'_>) -> Option<(Ast<'_, Name>, Style)> {
    let style = match node {
        NodeRef::ModuleDef(_) => Style::new(Kind::Namespace),
        NodeRef::StructDef(_) => Style::new(Kind::Struct).with(Modifier::Definition, true),
        NodeRef::EnumDef(_) => Style::new(Kind::Enum).with(Modifier::Definition, true),
        NodeRef::Variant(_) => Style::new(Kind::EnumMember).with(Modifier::Definition, true),
        NodeRef::TraitDef(_) => Style::new(Kind::Trait).with(Modifier::Definition, true),
        NodeRef::TypeAlias(_) => Style::new(Kind::Type).with(Modifier::Definition, true),
        NodeRef::AssociatedType(ty) => {
            Style::new(Kind::Type).with(Modifier::Definition, ty.ty().is_some())
        }
        NodeRef::NativeTypeDef(ty) => {
            let host = ty.is_host();
            Style::new(if host { Kind::Struct } else { Kind::Type })
                .with(Modifier::Host, host)
                .with(Modifier::Native, !host)
        }
        NodeRef::FnDef(function) => function_style(
            Kind::Function,
            function.body().is_some(),
            function.is_async(),
            function.is_native(),
        ),
        NodeRef::MethodDef(method) => function_style(
            Kind::Method,
            method.body().is_some(),
            method.is_async(),
            method.is_native(),
        ),
        NodeRef::ConstDef(item) => Style::new(Kind::Variable)
            .with(Modifier::Readonly, true)
            .with(Modifier::Definition, item.initializer().is_some()),
        NodeRef::StaticDef(item) => Style::new(Kind::Variable)
            .with(Modifier::Static, true)
            .with(Modifier::Readonly, item.is_val())
            .with(Modifier::Mutable, item.is_var())
            .with(Modifier::Definition, item.initializer().is_some()),
        NodeRef::Field(field) => Style::new(Kind::Property)
            .with(Modifier::Readonly, field.is_val())
            .with(Modifier::Mutable, field.is_var()),
        NodeRef::PayloadField(field) => return Some((field.name()?, Style::new(Kind::Property))),
        NodeRef::GenericParam(param) => {
            return Some((param.name()?, Style::new(Kind::TypeParameter)));
        }
        NodeRef::Param(param) => return Some((param.name()?, parameter())),
        NodeRef::ClosureParam(param) => return Some((param.name()?, parameter())),
        _ => return None,
    };
    Some((node.declaration_name()?, style))
}

fn function_style(kind: Kind, body: bool, asynchronous: bool, native: bool) -> Style {
    Style::new(kind)
        .with(Modifier::Definition, body)
        .with(Modifier::Async, asynchronous)
        .with(Modifier::Native, native)
}

fn parameter() -> Style {
    Style::new(Kind::Parameter).with(Modifier::Readonly, true)
}

pub(super) fn lexical(token: LexicalToken<'_>) -> Option<Style> {
    let kind = match token.lexical_kind() {
        TokenKind::LineComment | TokenKind::BlockComment => Kind::Comment,
        TokenKind::String
        | TokenKind::Char
        | TokenKind::ByteChar
        | TokenKind::ByteString
        | TokenKind::FormatStart
        | TokenKind::FormatText
        | TokenKind::FormatEnd => Kind::String,
        TokenKind::Number | TokenKind::Float => Kind::Number,
        TokenKind::DotDot
        | TokenKind::DotDotEq
        | TokenKind::Eq
        | TokenKind::Plus
        | TokenKind::PlusEq
        | TokenKind::Minus
        | TokenKind::MinusEq
        | TokenKind::Star
        | TokenKind::StarEq
        | TokenKind::Slash
        | TokenKind::SlashEq
        | TokenKind::Percent
        | TokenKind::PercentEq
        | TokenKind::Bang
        | TokenKind::Question
        | TokenKind::EqEq
        | TokenKind::NotEq
        | TokenKind::IdentityEq
        | TokenKind::IdentityNotEq
        | TokenKind::Lt
        | TokenKind::Gt
        | TokenKind::Le
        | TokenKind::Ge
        | TokenKind::Amp
        | TokenKind::AmpEq
        | TokenKind::Pipe
        | TokenKind::PipeEq
        | TokenKind::Caret
        | TokenKind::CaretEq
        | TokenKind::AmpAmp
        | TokenKind::PipePipe => Kind::Operator,
        _ if Keyword::from_spelling(token.text()).is_some() => Kind::Keyword,
        _ => return None,
    };
    Some(Style::new(kind))
}
