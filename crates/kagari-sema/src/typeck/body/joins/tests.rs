use crate::{analyze_source, db::SemanticDb};
use kagari_source::{
    diagnostic::DiagnosticKind,
    presentation::{Applicability, DiagnosticSource},
    source::SourceFile,
    source_database::SourceSnapshot,
};
use std::sync::Arc;

#[test]
fn enum_match_coverage_respects_guard_mutation_through_an_alias() {
    let source = include_str!("../../../../tests/fixtures/typeck/enum-match-guard-alias.kgr");
    let result = analyze_source(&SourceFile::new("alias.kgr", source)).unwrap();
    let [diagnostic] = result.diagnostics() else {
        panic!("{:?}", result.diagnostics())
    };
    assert_eq!(
        diagnostic.kind,
        DiagnosticKind::NonExhaustiveEnumMatch {
            enum_name: "Event".into(),
            uncovered_variants: vec!["Hit".into()],
        }
    );
    let span = diagnostic.span.unwrap();
    assert_eq!(&source[span.start..span.end], "unstable");
}

#[test]
fn enum_match_coverage_uses_checked_patterns_and_entire_payload_rows() {
    let source = include_str!("../../../../tests/fixtures/typeck/enum-match-coverage.kgr");
    let file = Arc::new(SourceFile::new("coverage.kgr", source));
    let cancel = Default::default();
    let snapshot = SemanticDb::default()
        .snapshot(SourceSnapshot::single_file(file.clone()), &cancel)
        .unwrap();
    let result = snapshot
        .module(file.id())
        .unwrap()
        .analyze(&cancel)
        .unwrap();
    let mut uncovered = Vec::new();
    let mut insertions = Vec::new();
    for diagnostic in result.diagnostics() {
        let DiagnosticKind::NonExhaustiveEnumMatch {
            enum_name,
            uncovered_variants,
        } = &diagnostic.kind
        else {
            panic!("unexpected diagnostic: {diagnostic}");
        };
        let span = diagnostic.span.unwrap();
        assert_eq!(diagnostic.kind.code(), "E0301");
        let record =
            snapshot.diagnostic_record(file.id(), diagnostic, |_| DiagnosticSource::Editable);
        let [fallback] = record.suggestions.as_slice() else {
            panic!("{record:?}")
        };
        assert_eq!(fallback.applicability, Applicability::HasPlaceholders);
        let [edit] = fallback.edits() else {
            panic!("{fallback:?}")
        };
        assert_eq!(edit.span.range.start, edit.span.range.end);
        assert_eq!(edit.span.file, file.id());
        assert_eq!(edit.replacement, ", _ => <value>");
        insertions.push(edit.span.range.start);
        uncovered.push((
            &source[span.start..span.end],
            enum_name.as_str(),
            uncovered_variants
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
        ));
    }
    assert_eq!(
        uncovered,
        [
            ("s", "State", vec!["Waiting", "Finished"]),
            ("s", "State", vec!["Waiting"]),
            ("pair", "Message<(bool, bool)>", vec!["Data"]),
            ("gap", "Message<char>", vec!["Data"]),
            ("ends", "Triple", vec!["Fields"]),
        ]
    );

    // The nested arm needs both a complete label mapping and actual
    // subpatterns. Neither a missing field name nor a missing value covers Data.
    for fields in ["right: true, : _, ..", "right: , .."] {
        let damaged = source.replace("right: true, ..", fields);
        let result = analyze_source(&SourceFile::new("damaged.kgr", &damaged)).unwrap();
        assert!(result.diagnostics().iter().any(|diagnostic| {
            matches!(&diagnostic.kind, DiagnosticKind::NonExhaustiveEnumMatch { uncovered_variants, .. }
                if uncovered_variants == &["Data"]) && diagnostic.span.is_some_and(|span| &damaged[span.start..span.end] == "msg")
        }), "{fields}: {:?}", result.diagnostics());
    }

    // Completing the templates must work with or without a trailing comma.
    let mut repaired = source.to_string();
    insertions.sort_unstable();
    for position in insertions.into_iter().rev() {
        repaired.insert_str(position, ", _ => 0");
    }
    let checked = analyze_source(&SourceFile::new("coverage.kgr", repaired)).unwrap();
    assert!(
        checked.diagnostics().is_empty(),
        "{:?}",
        checked.diagnostics()
    );
}

#[test]
fn conflicts_locate_only_values_that_can_establish_the_result() {
    for (body, code, actual, expected) in [
        (
            "match 1 { 0 => { return 0; }, 1 => 7, _ => { false } }",
            "E0310",
            "false",
            "7",
        ),
        ("val x: bool = { 7 }; 0", "E0218", "7", "bool"),
        ("return true;", "E0229", "true", "i32"),
        ("return;", "E0229", "return", "i32"),
        (
            "val read = || { if flag { return true; } 7 }; 0",
            "E0229",
            "true",
            "7",
        ),
        (
            "val read = || { if flag { return 7; } return false; }; 0",
            "E0229",
            "false",
            "7",
        ),
    ] {
        let source = SourceFile::new(
            "result.kgr",
            format!("fn test(flag: bool) -> i32 {{ {body} }}"),
        );
        let result = analyze_source(&source).unwrap();
        let [diagnostic] = result.diagnostics() else {
            panic!("{body}: {:?}", result.diagnostics());
        };
        assert_eq!(diagnostic.kind.code(), code, "{body}");
        let value = diagnostic.span.unwrap();
        let related = diagnostic
            .related()
            .expect("expected type has a local source");
        assert_eq!(&source.text()[value.start..value.end], actual, "{body}");
        assert_eq!(
            &source.text()[related.start..related.end],
            expected,
            "{body}"
        );
        assert_eq!(
            related.start,
            source.text().rfind(expected).unwrap(),
            "{body}"
        );
        assert!(result.into_codegen().is_err());
    }
}

#[test]
fn closure_returns_keep_distinct_context_and_tail_expectations() {
    for (tail, expected) in [("7", vec!["i32"]), (r#""other""#, vec!["i32", "String"])] {
        let source = SourceFile::new(
            "closure.kgr",
            format!(
                "fn test(flag: bool) {{ val f: fn() -> i32 = || {{ if flag {{ return false; }} {tail} }}; }}"
            ),
        );
        let result = analyze_source(&source).unwrap();
        let conflicts = result
            .diagnostics()
            .iter()
            .filter_map(|diagnostic| {
                let DiagnosticKind::ReturnTypeMismatch {
                    expected, found, ..
                } = &diagnostic.kind
                else {
                    return None;
                };
                assert_eq!(found, "bool");
                let value = diagnostic.span.unwrap();
                assert_eq!(&source.text()[value.start..value.end], "false");
                Some(expected.as_str())
            })
            .collect::<Vec<_>>();
        assert_eq!(conflicts, expected, "{:?}", result.diagnostics());
    }
}
