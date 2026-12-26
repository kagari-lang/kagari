//! LSP outline, folding, and selection adapters over a retained source snapshot.

use crate::{language, library};
use kagari_analyzer::{
    ide::{
        structure::{self, Fold, FoldKind},
        symbols::{self, Symbol, SymbolKind},
    },
    workspace::discovery::CommittedProjectGraph,
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity, span::Span};
use kagari_source::{identity::FileId, source::SourceFile};
use lsp_types::{
    DocumentSymbol, FoldingRange, FoldingRangeKind, Position, Range, SelectionRange,
    SymbolKind as LspKind,
};
use serde::Serialize;
use serde_json::{Value, to_value};
use std::sync::Arc;

pub(crate) fn document_symbols(
    input: &SourceFile,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let symbols =
        symbols::document_symbols(input, true, cancel).map_err(|_| "document symbols cancelled")?;
    let response = symbols
        .into_iter()
        .map(|symbol| project_symbol(input, symbol, cancel))
        .collect::<Result<Vec<_>, _>>()?;
    serialize(response, cancel)
}

pub(crate) fn folding_ranges(
    input: &SourceFile,
    lines_only: bool,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let folds = structure::folding_ranges(input, cancel).map_err(|_| "folding ranges cancelled")?;
    let mut response = folds
        .into_iter()
        .filter_map(|fold| project_fold(input, fold, lines_only, cancel).transpose())
        .collect::<Result<Vec<_>, _>>()?;
    if lines_only {
        // A match arm and its block can become the same line interval.
        response.dedup();
    }
    serialize(response, cancel)
}

pub(crate) fn selection_ranges(
    input: &SourceFile,
    positions: Vec<Position>,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let offsets = positions
        .into_iter()
        .map(|position| {
            cancel.check().map_err(|_| "selection ranges cancelled")?;
            language::offset(input, position).ok_or_else(|| {
                format!(
                    "invalid selection position {}:{}",
                    position.line, position.character
                )
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let chains = structure::selection_ranges(input, &offsets, cancel)
        .map_err(|_| "selection ranges cancelled")?;
    let response = chains
        .into_iter()
        .map(|chain| project_selection(input, chain, cancel))
        .collect::<Result<Vec<_>, _>>()?;
    serialize(response, cancel)
}

#[allow(deprecated)] // lsp-types still requires the legacy `deprecated` field.
fn project_symbol(
    input: &SourceFile,
    symbol: Symbol,
    cancel: &CancellationToken,
) -> Result<DocumentSymbol, String> {
    cancel.check().map_err(|_| "document symbols cancelled")?;
    let children = symbol
        .children
        .into_iter()
        .map(|child| project_symbol(input, child, cancel))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(DocumentSymbol {
        name: symbol.name,
        detail: symbol.detail,
        kind: symbol_kind(symbol.kind),
        tags: None,
        deprecated: None,
        range: project_range(input, symbol.range)?,
        selection_range: project_range(input, symbol.selection_range)?,
        children: (!children.is_empty()).then_some(children),
    })
}

/// Separate client labels from canonical package IDs and synthetic file identities.
pub(super) fn module_label(
    roots: &[Arc<CommittedProjectGraph>],
    file: FileId,
    module: &ModuleIdentity,
) -> Option<String> {
    let package = roots
        .iter()
        .flat_map(|root| root.authored_modules(file))
        .find_map(|(name, owner, _)| (owner.package() == module.package()).then_some(name))
        .or_else(|| library::package_alias(file, module.package()));
    let mut parts = package.into_iter().chain(module.segments());
    let mut label = parts.next()?.to_owned();
    for segment in parts {
        label.push_str("::");
        label.push_str(segment);
    }
    Some(label)
}

pub(super) fn symbol_kind(kind: SymbolKind) -> LspKind {
    match kind {
        SymbolKind::Module => LspKind::MODULE,
        SymbolKind::Function => LspKind::FUNCTION,
        SymbolKind::Method => LspKind::METHOD,
        SymbolKind::Const => LspKind::CONSTANT,
        SymbolKind::Static => LspKind::VARIABLE,
        SymbolKind::Struct | SymbolKind::NativeType => LspKind::STRUCT,
        SymbolKind::Enum => LspKind::ENUM,
        SymbolKind::Variant => LspKind::ENUM_MEMBER,
        SymbolKind::Field => LspKind::FIELD,
        SymbolKind::Trait => LspKind::INTERFACE,
        SymbolKind::Impl => LspKind::OBJECT,
        SymbolKind::TypeAlias | SymbolKind::AssociatedType => LspKind::TYPE_PARAMETER,
    }
}

fn project_fold(
    input: &SourceFile,
    fold: Fold,
    lines_only: bool,
    cancel: &CancellationToken,
) -> Result<Option<FoldingRange>, String> {
    cancel.check().map_err(|_| "folding ranges cancelled")?;
    let range = project_range(input, fold.span)?;
    let mut end_line = range.end.line;
    // A line-only client hides the whole last line, including a closing
    // delimiter, a following declaration or a comment outside this fold.
    if lines_only
        && input.text()[fold.span.end..]
            .chars()
            .take_while(|&ch| ch != '\n')
            .any(|ch| !ch.is_whitespace())
    {
        end_line = end_line.saturating_sub(1);
        if end_line <= range.start.line {
            return Ok(None);
        }
    }
    Ok(Some(FoldingRange {
        start_line: range.start.line,
        start_character: (!lines_only).then_some(range.start.character),
        end_line,
        end_character: (!lines_only).then_some(range.end.character),
        kind: Some(match fold.kind {
            FoldKind::Region => FoldingRangeKind::Region,
            FoldKind::Imports => FoldingRangeKind::Imports,
            FoldKind::Comment => FoldingRangeKind::Comment,
        }),
        collapsed_text: None,
    }))
}

fn project_selection(
    input: &SourceFile,
    chain: Vec<Span>,
    cancel: &CancellationToken,
) -> Result<SelectionRange, String> {
    let mut parent = None;
    for span in chain.into_iter().rev() {
        cancel.check().map_err(|_| "selection ranges cancelled")?;
        parent = Some(SelectionRange {
            range: project_range(input, span)?,
            parent: parent.map(Box::new),
        });
    }
    parent.ok_or_else(|| "selection position has no source range".into())
}

fn project_range(input: &SourceFile, span: Span) -> Result<Range, String> {
    language::range(input, span).ok_or_else(|| "syntax range is not a valid document range".into())
}

fn serialize(response: impl Serialize, cancel: &CancellationToken) -> Result<Value, String> {
    cancel.check().map_err(|_| "syntax request cancelled")?;
    let value = to_value(response).map_err(|error| error.to_string())?;
    cancel.check().map_err(|_| "syntax request cancelled")?;
    Ok(value)
}

#[cfg(test)]
mod tests {
    use lsp_types::{
        DocumentSymbol, FoldingRange, FoldingRangeKind, Position, Range, SelectionRange,
    };
    use serde_json::from_value;

    use super::{
        CancellationToken, SourceFile, document_symbols, folding_ranges, selection_ranges,
    };

    #[test]
    fn line_only_folding_merges_the_arm_with_its_block() {
        let text = include_str!("../../tests/fixtures/lsp/syntax-structure.kgr");
        let input = SourceFile::new("memory://arms.kgr", text);
        let start = text
            .lines()
            .position(|line| line.contains("_ => {"))
            .unwrap() as u32;
        let at_arm = |lines_only| {
            let folds: Vec<FoldingRange> = from_value(
                folding_ranges(&input, lines_only, &CancellationToken::default()).unwrap(),
            )
            .unwrap();
            folds
                .into_iter()
                .filter(|fold| fold.start_line == start)
                .collect::<Vec<_>>()
        };
        let exact = at_arm(false);
        assert_eq!(exact.len(), 2);
        assert_ne!(exact[0].start_character, exact[1].start_character);
        let lines = at_arm(true);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].end_line, start + 1);
    }

    #[test]
    fn syntax_adapters_project_utf16_coordinates_from_the_same_snapshot() {
        // CRLF and a supplementary character distinguish line and column encodings.
        let input = SourceFile::new(
            "memory://utf16.kgr",
            concat!(
                "fn read() /* 中😀 */ {\r\n    /* 中😀 */ call((value))\r\n}\r\n",
                "impl /* 中😀 */ Shape<i32> { fn scale<U>(self, value: /* note */ U) -> U { value } }\r\n",
                "/* 中😀 */ use a;\r\nuse b; fn visible() {}\r\n"
            ),
        );
        let cancel = CancellationToken::default();
        let symbols: Vec<DocumentSymbol> =
            from_value(document_symbols(&input, &cancel).unwrap()).unwrap();
        assert_eq!(symbols[0].name, "read");
        assert_eq!(
            symbols[0].selection_range,
            Range::new(Position::new(0, 3), Position::new(0, 7))
        );
        assert_eq!(symbols[0].range.end, Position::new(2, 1));
        let implementation = &symbols[1];
        assert_eq!(implementation.name, "impl Shape<i32>");
        assert_eq!(
            implementation.selection_range,
            Range::new(Position::new(3, 15), Position::new(3, 25))
        );
        let methods = implementation.children.as_ref().unwrap();
        assert_eq!(
            methods[0].detail.as_deref(),
            Some("fn<U>(self, value: U) -> U")
        );

        let folds: Vec<FoldingRange> =
            from_value(folding_ranges(&input, false, &cancel).unwrap()).unwrap();
        assert_eq!(folds.len(), 2);
        assert_eq!(folds[0].kind, Some(FoldingRangeKind::Region));
        assert_eq!(
            (folds[0].start_line, folds[0].start_character),
            (0, Some(21))
        );
        assert_eq!((folds[0].end_line, folds[0].end_character), (2, Some(0)));

        assert_eq!(folds[1].kind, Some(FoldingRangeKind::Imports));
        assert_eq!(
            (folds[1].start_line, folds[1].start_character),
            (4, Some(10))
        );
        assert_eq!((folds[1].end_line, folds[1].end_character), (5, Some(6)));
        let lines: Vec<FoldingRange> =
            from_value(folding_ranges(&input, true, &cancel).unwrap()).unwrap();
        // Keep the closing brace and the declaration after the second import visible.
        assert_eq!(lines.len(), 1);
        assert_eq!((lines[0].start_line, lines[0].end_line), (0, 1));
        assert_eq!(
            (lines[0].start_character, lines[0].end_character),
            (None, None)
        );

        let positions = vec![Position::new(1, 22), Position::new(6, 0)];
        let selections: Vec<SelectionRange> =
            from_value(selection_ranges(&input, positions, &cancel).unwrap()).unwrap();
        assert_eq!(selections.len(), 2);
        assert_eq!(
            selections[0].range,
            Range::new(Position::new(1, 20), Position::new(1, 25))
        );
        assert_eq!(
            selections[0].parent.as_ref().unwrap().range,
            Range::new(Position::new(1, 19), Position::new(1, 26))
        );
        assert_eq!(
            selections[1].range,
            Range::new(Position::new(0, 0), Position::new(6, 0))
        );
        assert!(selections[1].parent.is_none());
        assert_eq!(
            selection_ranges(&input, vec![Position::new(1, 9)], &cancel),
            Err("invalid selection position 1:9".into())
        );
    }
}
