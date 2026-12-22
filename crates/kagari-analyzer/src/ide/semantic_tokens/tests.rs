use super::{Kind, Modifier, classify};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_core_source::include_foundation;
use kagari_sema::db::SemanticDb;
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use std::sync::Arc;

const SOURCE: &str = include_str!("../../../tests/fixtures/lsp/semantic-tokens.kgr");

#[test]
fn semantic_styles_follow_bindings_and_authored_declaration_flavors() {
    let file = Arc::new(SourceFile::new("mem://semantic-tokens", SOURCE));
    let cancel = CancellationToken::default();
    let inputs = include_foundation(SourceSnapshot::single_file(file.clone()), &cancel).unwrap();
    let view = SemanticDb::default().snapshot(inputs, &cancel).unwrap();
    let tokens = classify(
        &file,
        &[Arc::new(view)],
        Span::new(0, SOURCE.len()),
        &cancel,
    )
    .unwrap();

    let find = |name: &str| {
        tokens
            .iter()
            .filter(|token| &SOURCE[token.span.start..token.span.end] == name)
            .map(|token| token.style)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        find("value")
            .iter()
            .map(|style| style.kind)
            .collect::<Vec<_>>(),
        [Kind::Parameter, Kind::Keyword, Kind::Property]
    );
    for (name, kind, modifier) in [
        ("Sample", Kind::Struct, Modifier::Definition),
        ("Handle", Kind::Struct, Modifier::Host),
        ("signal", Kind::Function, Modifier::Native),
        ("Measure", Kind::Trait, Modifier::Declaration),
        ("offset", Kind::Parameter, Modifier::Readonly),
        ("value", Kind::Property, Modifier::Readonly),
        ("Ready", Kind::EnumMember, Modifier::Definition),
        ("answer", Kind::Function, Modifier::Async),
    ] {
        let styles = find(name);
        assert!(
            styles
                .iter()
                .any(|style| style.kind == kind && style.has(modifier)),
            "{name}: {styles:?}"
        );
    }
    for (name, kind, modifier) in [
        ("number", Kind::Variable, Modifier::Readonly),
        ("input", Kind::Parameter, Modifier::Readonly),
        ("BASE", Kind::Variable, Modifier::Static),
    ] {
        let styles = find(name);
        assert_eq!(styles.len(), 2, "{name}");
        assert!(
            styles
                .iter()
                .all(|style| style.kind == kind && style.has(modifier)),
            "{name}: {styles:?}"
        );
        assert!(styles[0].has(Modifier::Declaration));
        assert!(!styles[1].has(Modifier::Declaration));
    }
    assert_eq!(find("/* 中😀 */")[0].kind, Kind::Comment);
    assert_eq!(find("// End-of-file comment.")[0].kind, Kind::Comment);
    assert_eq!(find("+")[0].kind, Kind::Operator);
}
