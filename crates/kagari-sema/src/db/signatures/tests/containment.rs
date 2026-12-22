use super::*;
use std::fmt::Write;

fn diagnostics(text: &str) -> Vec<Diagnostic> {
    let mut sources = SourceDatabase::default();
    let id = sources
        .set("records.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    query(&mut SemanticDb::default(), &sources)
        .module(id)
        .unwrap()
        .signature_diagnostics(&CancellationToken::default())
        .unwrap()
        .to_vec()
}

#[test]
fn value_fields_follow_stored_arguments_and_known_projection_outputs() {
    let text = include_str!("../../../../tests/fixtures/analysis/value_containment.kgr");
    let errors = diagnostics(text);
    let mut sites = Vec::new();
    for error in &errors {
        let DiagnosticKind::InvalidValueStruct { name, .. } = &error.kind else {
            panic!("unexpected diagnostics: {errors:?}");
        };
        let Span { start, end } = error.span.unwrap();
        sites.push((name.as_str(), &text[start..end], start));
    }
    sites.sort_unstable_by_key(|site| site.2);
    assert_eq!(
        sites,
        [
            ("Unused", "var", text.find("var left").unwrap()),
            ("Unused", "var", text.find("var right").unwrap()),
            ("Growing", "Growing", text.find("Growing<T>").unwrap()),
            ("Closed", "Closed", text.find("Closed {").unwrap()),
        ],
    );
}

#[test]
fn containment_depth_is_independent_of_type_expression_depth() {
    let mut source = String::new();
    for i in 0..64 {
        writeln!(
            source,
            "value struct V{i} {{ val left: V{0}, val right: V{0} }}",
            i + 1
        )
        .unwrap();
    }
    source.push_str("value struct V64 { val item: i32 }");
    assert!(diagnostics(&source).is_empty());
    let errors = diagnostics(&source.replace("i32", "V0"));
    assert!(
        matches!(errors.as_slice(), [Diagnostic { kind: DiagnosticKind::InvalidValueStruct { name, .. }, .. }] if name == "V64"),
        "{errors:?}"
    );
}
