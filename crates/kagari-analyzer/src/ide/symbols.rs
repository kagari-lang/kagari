//! Syntax-only document outline for a retained physical source snapshot.

use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    span::Span,
};
use kagari_source::source::SourceFile;
use kagari_syntax::{
    ast::{
        borrow::{Ast, AstNode},
        misc::{GenericParamList, ParamList},
        ty::TypeSyntax,
        views::TypeView,
        visit::NodeRef,
    },
    parser::{Parse, ParseOptions, parse},
};

#[cfg(test)]
mod tests;

/// A declared entity in the document outline, independent of editor protocols.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymbolKind {
    Module,
    Function,
    Method,
    Const,
    Static,
    Struct,
    Enum,
    Variant,
    Field,
    Trait,
    Impl,
    TypeAlias,
    AssociatedType,
    NativeType,
}

/// An outline entry whose spans are UTF-8 bytes in the input snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbol {
    pub name: String,
    /// Authored signature, generics, or type, without the body or initializer.
    pub detail: Option<String>,
    pub kind: SymbolKind,
    /// Declaration extent, including directly attached line docs.
    pub range: Span,
    /// Declared name, or the target type for an impl; contained by `range`.
    pub selection_range: Span,
    /// Authored receiver path, without generic arguments, for impl members.
    pub(crate) receiver_path: Box<[Span]>,
    pub children: Vec<Symbol>,
}

/// Returns module declarations and their members in authored order.
/// Imports, local declarations and missing names are not outline entries. No
/// external file or semantic context is consulted, even for recovered syntax.
/// Omit details for callers that only consume names and navigation sites.
///
/// # Errors
///
/// Returns [`Cancelled`] if cancellation is observed.
pub fn document_symbols(
    input: &SourceFile,
    details: bool,
    cancel: &CancellationToken,
) -> Result<Vec<Symbol>, Cancelled> {
    let parsed = parse(input, ParseOptions::default(), cancel)?;
    parsed_symbols(&parsed, details, cancel)
}

pub(crate) fn parsed_symbols(
    parsed: &Parse,
    details: bool,
    cancel: &CancellationToken,
) -> Result<Vec<Symbol>, Cancelled> {
    let mut symbols = Vec::new();
    collect(parsed.module().body().into(), &mut symbols, details, cancel)?;
    Ok(symbols)
}

fn collect(
    node: NodeRef<'_>,
    output: &mut Vec<Symbol>,
    details: bool,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    cancel.check()?;
    match node {
        NodeRef::ModuleBody(_)
        | NodeRef::FieldList(_)
        | NodeRef::VariantList(_)
        | NodeRef::NamedPayload(_) => {
            for child in node.children() {
                collect(child, output, details, cancel)?;
            }
        }
        _ => {
            if let Some(mut symbol) = declaration(node, details, cancel)? {
                if matches!(
                    symbol.kind,
                    SymbolKind::Module
                        | SymbolKind::Struct
                        | SymbolKind::Enum
                        | SymbolKind::Variant
                        | SymbolKind::Trait
                        | SymbolKind::Impl
                        | SymbolKind::NativeType
                ) {
                    for child in node.children() {
                        collect(child, &mut symbol.children, details, cancel)?;
                    }
                }
                output.push(symbol);
            }
        }
    }
    cancel.check()
}

fn declaration(
    node: NodeRef<'_>,
    details: bool,
    cancel: &CancellationToken,
) -> Result<Option<Symbol>, Cancelled> {
    let kind = match node {
        NodeRef::ModuleDef(_) => SymbolKind::Module,
        NodeRef::FnDef(_) => SymbolKind::Function,
        NodeRef::MethodDef(_) => SymbolKind::Method,
        NodeRef::ConstDef(_) => SymbolKind::Const,
        NodeRef::StaticDef(_) => SymbolKind::Static,
        NodeRef::StructDef(_) => SymbolKind::Struct,
        NodeRef::EnumDef(_) => SymbolKind::Enum,
        NodeRef::Variant(_) => SymbolKind::Variant,
        NodeRef::Field(_) | NodeRef::PayloadField(_) => SymbolKind::Field,
        NodeRef::TraitDef(_) => SymbolKind::Trait,
        NodeRef::ImplBlock(_) => SymbolKind::Impl,
        NodeRef::TypeAlias(_) => SymbolKind::TypeAlias,
        NodeRef::AssociatedType(_) => SymbolKind::AssociatedType,
        NodeRef::NativeTypeDef(_) => SymbolKind::NativeType,
        _ => return Ok(None),
    };
    let mut receiver_path = Box::default();
    let (name, selection_range) = match node {
        NodeRef::ImplBlock(implementation) => {
            let Some(target) = implementation.target_type() else {
                return Ok(None);
            };
            if target.source_text().is_empty() {
                return Ok(None);
            }
            receiver_path = receiver(target).unwrap_or_default();
            let mut header = String::from("impl ");
            if let Some(trait_ref) = implementation.trait_ref() {
                append(&mut header, trait_ref.into(), cancel)?;
                header.push_str(" for ");
            }
            append(&mut header, target.into(), cancel)?;
            (header, target.body_span())
        }
        other => {
            let name = match other {
                NodeRef::PayloadField(field) => field.name(),
                _ => other.declaration_name(),
            };
            let Some(name) = name else {
                return Ok(None);
            };
            (name.source_text().to_owned(), name.body_span())
        }
    };
    let range = declaration_range(node);
    Ok(
        (range.start <= selection_range.start && selection_range.end <= range.end).then_some(
            Symbol {
                name,
                detail: if details { detail(node, cancel)? } else { None },
                kind,
                range,
                selection_range,
                receiver_path,
                children: Vec::new(),
            },
        ),
    )
}

fn receiver(mut ty: Ast<'_, TypeSyntax>) -> Option<Box<[Span]>> {
    let path = loop {
        match ty.view() {
            TypeView::Named(path) => break path,
            TypeView::Applied(applied) => break applied.path()?,
            TypeView::Grouped(group) => ty = group.ty()?,
            _ => return None,
        }
    };
    Some(path.segments().map(|name| name.body_span()).collect())
}

fn detail(node: NodeRef<'_>, cancel: &CancellationToken) -> Result<Option<String>, Cancelled> {
    let part = match node {
        NodeRef::FnDef(item) if item.data().result.is_none() || item.return_type().is_some() => {
            return signature(
                item.is_async(),
                item.generic_params(),
                item.param_list(),
                item.return_type(),
                cancel,
            );
        }
        NodeRef::MethodDef(item)
            if item.data().result.is_none() || item.return_type().is_some() =>
        {
            return signature(
                item.is_async(),
                item.generic_params(),
                item.param_list(),
                item.return_type(),
                cancel,
            );
        }
        NodeRef::ConstDef(item) => item.ty().map(NodeRef::Type),
        NodeRef::StaticDef(item) => item.ty().map(NodeRef::Type),
        NodeRef::TypeAlias(item) => item.ty().map(NodeRef::Type),
        NodeRef::AssociatedType(item) => item.ty().map(NodeRef::Type),
        NodeRef::Field(item) => item.ty().map(NodeRef::Type),
        NodeRef::PayloadField(item) => item.ty().map(NodeRef::Type),
        NodeRef::StructDef(item) => item.generic_params().map(NodeRef::GenericParamList),
        NodeRef::NativeTypeDef(item) => item.generic_params().map(NodeRef::GenericParamList),
        NodeRef::TraitDef(item) => item.generic_params().map(NodeRef::GenericParamList),
        NodeRef::EnumDef(item) => item.generic_params().map(NodeRef::GenericParamList),
        NodeRef::Variant(item) => item.payload_types().map(NodeRef::TuplePayload),
        _ => None,
    };
    let mut text = String::new();
    if let Some(part) = part {
        append(&mut text, part, cancel)?;
    }
    Ok((!text.is_empty()).then_some(text))
}

fn signature(
    asynchronous: bool,
    generics: Option<Ast<'_, GenericParamList>>,
    params: Ast<'_, ParamList>,
    result: Option<Ast<'_, TypeSyntax>>,
    cancel: &CancellationToken,
) -> Result<Option<String>, Cancelled> {
    if params.data().open.as_ref().is_none() || params.data().close.as_ref().is_none() {
        return Ok(None);
    }
    let mut text = String::from(if asynchronous { "async fn" } else { "fn" });
    if let Some(generics) = generics {
        append(&mut text, generics.into(), cancel)?;
    }
    append(&mut text, params.into(), cancel)?;
    if let Some(result) = result {
        text.push_str(" -> ");
        append(&mut text, result.into(), cancel)?;
    }
    Ok(Some(text))
}

// Preserve the authored type and parameter tokens. A comment is a separator,
// never a line break or embedded documentation in the one-line outline.
fn append(
    text: &mut String,
    node: NodeRef<'_>,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    let mut gap = false;
    for token in node.tokens() {
        cancel.check()?;
        if token.lexical_kind().is_trivia() {
            gap = true;
            continue;
        }
        if gap
            && !text.ends_with(['(', '[', '<'])
            && !matches!(token.text(), ")" | "]" | ">" | "," | ":")
        {
            text.push(' ');
        }
        text.push_str(token.text());
        gap = false;
    }
    Ok(())
}

pub(super) fn declaration_range(node: NodeRef<'_>) -> Span {
    let text = node.source().text();
    let mut range = node.body_span();
    let leading_start = node.full_span().start;
    let Some((mut preceding, indent)) = text
        .get(leading_start..range.start)
        .and_then(|leading| leading.rsplit_once('\n'))
    else {
        return range;
    };
    if !indent.trim().is_empty() {
        return range;
    }
    loop {
        let (earlier, line) = preceding.rsplit_once('\n').unwrap_or(("", preceding));
        let comment = line.trim_start();
        if !comment.starts_with("///") {
            break;
        }
        range.start = leading_start + preceding.len() - comment.len();
        preceding = earlier;
    }
    range
}
