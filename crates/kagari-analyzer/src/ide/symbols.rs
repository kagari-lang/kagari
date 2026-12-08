//! Syntax-only document outline for a retained physical source snapshot.

use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    span::Span,
};
use kagari_source::source::SourceFile;
use kagari_syntax::{
    ast::visit::NodeRef,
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
    pub kind: SymbolKind,
    /// Declaration extent, including directly attached line docs.
    pub range: Span,
    /// Declared name, or the target type for an impl; contained by `range`.
    pub selection_range: Span,
    pub children: Vec<Symbol>,
}

/// Returns module declarations and their members in authored order.
/// Imports, local declarations and missing names are not outline entries. No
/// external file or semantic context is consulted, even for recovered syntax.
///
/// # Errors
///
/// Returns [`Cancelled`] if cancellation is observed.
pub fn document_symbols(
    input: &SourceFile,
    cancel: &CancellationToken,
) -> Result<Vec<Symbol>, Cancelled> {
    let parsed = parse(input, ParseOptions::default(), cancel)?;
    parsed_symbols(&parsed, cancel)
}

pub(crate) fn parsed_symbols(
    parsed: &Parse,
    cancel: &CancellationToken,
) -> Result<Vec<Symbol>, Cancelled> {
    let mut symbols = Vec::new();
    collect(
        parsed.module().body().into(),
        parsed.source().text(),
        &mut symbols,
        cancel,
    )?;
    Ok(symbols)
}

fn collect(
    node: NodeRef<'_>,
    text: &str,
    output: &mut Vec<Symbol>,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    cancel.check()?;
    match node {
        NodeRef::ModuleBody(_)
        | NodeRef::FieldList(_)
        | NodeRef::VariantList(_)
        | NodeRef::NamedPayload(_) => {
            for child in node.children() {
                collect(child, text, output, cancel)?;
            }
        }
        _ => {
            if let Some(mut symbol) = declaration(node, text) {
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
                        collect(child, text, &mut symbol.children, cancel)?;
                    }
                }
                output.push(symbol);
            }
        }
    }
    cancel.check()
}

fn declaration(node: NodeRef<'_>, text: &str) -> Option<Symbol> {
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
        _ => return None,
    };
    let (name, selection_range) = match node {
        NodeRef::ImplBlock(implementation) => {
            let target = implementation.target_type()?;
            let target_text = target.source_text().trim();
            if target_text.is_empty() {
                return None;
            }
            let header = match implementation.trait_ref() {
                Some(trait_ref) => format!("impl {} for {target_text}", trait_ref.source_text()),
                None => format!("impl {target_text}"),
            };
            (
                header.split_whitespace().collect::<Vec<_>>().join(" "),
                target.body_span(),
            )
        }
        other => {
            let name = match other {
                NodeRef::PayloadField(field) => field.name()?,
                _ => other.declaration_name()?,
            };
            (name.source_text().to_owned(), name.body_span())
        }
    };
    let range = declaration_range(node, text);
    (range.start <= selection_range.start && selection_range.end <= range.end).then_some(Symbol {
        name,
        kind,
        range,
        selection_range,
        children: Vec::new(),
    })
}

fn declaration_range(node: NodeRef<'_>, text: &str) -> Span {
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
