use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_source::source::SourceFile;

use super::{Symbol, SymbolKind, document_symbols};

#[test]
fn outline_keeps_declaration_order_and_nested_names_without_analysis() {
    let text = include_str!("../../../tests/fixtures/lsp/syntax-structure.kgr");
    let input = SourceFile::new("memory://outline.kgr", text);
    let symbols = document_symbols(&input, &CancellationToken::default()).unwrap();
    let [module] = symbols.as_slice() else {
        panic!("expected one top-level module")
    };
    assert_eq!(module.kind, SymbolKind::Module);
    assert_eq!(module.name, "shapes");
    assert_eq!(&text[module.range.start..module.range.end], text.trim_end());
    let [structure, enumeration, interface, implementation, function] = module.children.as_slice()
    else {
        panic!("expected five outline entries; imports aren't declarations in the outline")
    };
    assert_eq!(
        outline_entries(&module.children),
        [
            ("Box", SymbolKind::Struct),
            ("Reply", SymbolKind::Enum),
            ("Read", SymbolKind::Trait),
            ("impl Read<T> for Box<T>", SymbolKind::Impl),
            ("pick", SymbolKind::Function),
        ]
    );
    assert_eq!(
        outline_entries(&structure.children),
        [("value", SymbolKind::Field)]
    );
    assert_eq!(
        outline_entries(&enumeration.children),
        [
            ("Missing", SymbolKind::Variant),
            ("Found", SymbolKind::Variant)
        ]
    );
    assert_eq!(
        outline_entries(&enumeration.children[1].children),
        [("item", SymbolKind::Field)]
    );
    let members = [
        ("Item", SymbolKind::AssociatedType),
        ("LIMIT", SymbolKind::Const),
        ("read", SymbolKind::Method),
    ];
    assert_eq!(outline_entries(&interface.children), members);
    assert_eq!(outline_entries(&implementation.children), members);
    assert_eq!(
        &text[structure.range.start..structure.range.end],
        "/// A generic box.\n    /// Stores a single value.\n    #[tag]\n    pub struct Box<T> {\n        val value: T,\n    }"
    );
    assert!(text[function.range.start..].starts_with("fn pick"));
    assert_ranges(text, module);
}

#[test]
fn outline_skips_a_missing_name_but_keeps_a_recovered_neighbor() {
    let input = SourceFile::new("recover.kgr", "fn () {}\nfn retained(");
    let cancel = CancellationToken::default();
    let symbols = document_symbols(&input, &cancel).unwrap();
    assert_eq!(
        outline_entries(&symbols),
        [("retained", SymbolKind::Function)]
    );
    assert_ranges(input.text(), &symbols[0]);
    cancel.cancel();
    assert_eq!(document_symbols(&input, &cancel), Err(Cancelled));
}

fn outline_entries(symbols: &[Symbol]) -> Vec<(&str, SymbolKind)> {
    symbols
        .iter()
        .map(|symbol| (symbol.name.as_str(), symbol.kind))
        .collect()
}

fn assert_ranges(text: &str, symbol: &Symbol) {
    assert!(symbol.range.start <= symbol.selection_range.start);
    assert!(symbol.selection_range.end <= symbol.range.end);
    let selected = &text[symbol.selection_range.start..symbol.selection_range.end];
    assert_eq!(
        selected,
        if symbol.kind == SymbolKind::Impl {
            "Box<T>"
        } else {
            symbol.name.as_str()
        }
    );
    for child in &symbol.children {
        assert!(symbol.range.start <= child.range.start && child.range.end <= symbol.range.end);
        assert_ranges(text, child);
    }
}
