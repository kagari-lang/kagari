use super::harness::{Scratch, TestLspClient, file_uri};
use lsp_types::{
    Diagnostic, DiagnosticSeverity, DiagnosticTag, DidChangeConfigurationParams,
    DidChangeWatchedFilesParams, FileChangeType, FileEvent, NumberOrString, Position, Range,
    notification::{DidChangeConfiguration, DidChangeWatchedFiles},
};
use serde_json::json;
use std::fs;

const ROOT: &str = include_str!("../../tests/fixtures/lsp-lint-root.kgr");
const CHILD: &str = include_str!("../../tests/fixtures/lsp-lint-child.kgr");

#[test]
fn derived_hash_warning_tracks_an_unopened_sibling_without_an_overlay_edit() {
    const MODEL: &str = include_str!("../../tests/fixtures/lsp/derive-model.kgr");
    const MANUAL: &str = include_str!("../../tests/fixtures/lsp/derive-manual.kgr");
    let scratch = Scratch::new();
    let root = scratch.package("mixed", "mod model;\nmod manual;\n");
    let model = root.join("model.kgr");
    let manual = root.join("manual.kgr");
    fs::write(&model, MODEL).unwrap();
    fs::write(&manual, "").unwrap();
    let uri = file_uri(&model);
    let mut client = TestLspClient::start(&scratch.0, &[&root], Default::default());
    client.open(&uri, 1, MODEL);
    let update = |client: &TestLspClient, text: &str| {
        fs::write(&manual, text).unwrap();
        client.notify::<DidChangeWatchedFiles>(DidChangeWatchedFilesParams {
            changes: vec![FileEvent::new(file_uri(&manual), FileChangeType::CHANGED)],
        });
    };
    let has_code = |item: &Diagnostic, code: &str| matches!(&item.code, Some(NumberOrString::String(actual)) if actual == code);
    // Keep an unrelated warning so a transient empty invalidation is never
    // confused with the result from a newly checked snapshot.
    let original = client.wait_diagnostics(&uri, 1);
    assert_eq!(original.diagnostics.len(), 1, "{original:?}");
    assert!(has_code(&original.diagnostics[0], "unused_parameter"));
    assert_eq!(original.diagnostics[0].tags, None);
    update(&client, MANUAL);
    let published = client.wait_diagnostics(&uri, 1);
    assert_eq!(published.diagnostics.len(), 2, "{published:?}");
    let warning = published
        .diagnostics
        .iter()
        .find(|item| has_code(item, "derived_hash_with_manual_eq"))
        .unwrap();
    assert_eq!(warning.source.as_deref(), Some("kagari-lint"));
    assert_eq!(
        warning.range,
        Range::new(Position::new(0, 16), Position::new(0, 20))
    );
    let related = warning.related_information.as_deref().unwrap();
    assert_eq!(related.len(), 1);
    assert_eq!(related[0].location.uri, file_uri(&manual));
    assert_eq!(related[0].location.range.start, Position::new(4, 0));
    update(&client, "");
    assert_eq!(client.wait_diagnostics(&uri, 1), original);
    assert!(
        client
            .shutdown()
            .iter()
            .all(|publication| publication.uri == uri)
    );
}

#[test]
fn open_file_lint_merges_with_sema_and_can_be_toggled_live() {
    let scratch = Scratch::new();
    let root = scratch.package("optional-lint", ROOT);
    fs::write(root.join("child.kgr"), CHILD).unwrap();
    let uri = file_uri(&root.join("child.kgr"));
    let mut client = TestLspClient::start_with_capabilities(
        &scratch.0,
        &[&root],
        Default::default(),
        serde_json::from_value(json!({
            "textDocument": {"publishDiagnostics": {"tagSupport": {"valueSet": [1]}}}
        }))
        .unwrap(),
    );
    client.open(&uri, 1, CHILD);

    let merged = client.wait_diagnostics(&uri, 1);
    let lint = merged
        .diagnostics
        .iter()
        .filter(|item| item.source.as_deref() == Some("kagari-lint"))
        .collect::<Vec<_>>();
    assert_eq!(lint.len(), 7, "{merged:?}");
    let variant = lint.iter().find(|item| {
        matches!(&item.code, Some(NumberOrString::String(code)) if code == "non_upper_camel_case")
    }).unwrap();
    assert_eq!(variant.severity, Some(DiagnosticSeverity::ERROR));
    assert!(variant.message.contains("Use public spelling"));
    let line = CHILD
        .lines()
        .position(|line| line.contains("second_status"))
        .unwrap() as u32;
    assert_eq!(
        variant.range,
        Range::new(Position::new(line, 4), Position::new(line, 17))
    );
    assert!(lint.iter().any(|item| {
        matches!(&item.code, Some(NumberOrString::String(code)) if code == "unfulfilled_lint_expectations")
            && item.message.contains("Check callback locals")
            && item.tags.is_none()
    }));
    let pattern = lint.iter().find(|item| {
        matches!(&item.code, Some(NumberOrString::String(code)) if code == "suspicious_pattern")
    }).unwrap();
    assert_eq!(
        pattern.range,
        Range::new(Position::new(22, 11), Position::new(22, 16))
    );
    assert!(pattern.message.contains("binds nothing"));
    for (rule, line, column, name, unused) in [
        ("unused_parameter", 3, 8, "visible", true),
        ("unused_binding", 4, 8, "unused", true),
        ("unnecessary_var", 4, 8, "unused", false),
        ("unused_parameter", 5, 17, "arg", true),
    ] {
        let item = lint
            .iter()
            .find(|item| {
                item.range.start.line == line
                    && matches!(&item.code, Some(NumberOrString::String(actual)) if actual == rule)
            })
            .unwrap();
        assert!(item.message.contains(name));
        assert_eq!(
            item.message.contains("Audit callback parameters"),
            rule == "unused_parameter"
        );
        assert_eq!(
            item.range,
            Range::new(
                Position::new(line, column),
                Position::new(line, column + name.len() as u32)
            )
        );
        assert_eq!(item.tags, unused.then(|| vec![DiagnosticTag::UNNECESSARY]));
    }
    let sema = merged
        .diagnostics
        .iter()
        .filter(|item| item.source.as_deref() == Some("kagari"))
        .cloned()
        .collect::<Vec<_>>();
    assert!(
        sema.iter()
            .any(|item| item.message.contains("unknown_name"))
    );

    for error in ["E0307", "E0108"] {
        assert!(
            sema.iter().any(
                |item| matches!(&item.code, Some(NumberOrString::String(code)) if code == error)
            ),
            "{sema:?}"
        );
    }
    client.notify::<DidChangeConfiguration>(DidChangeConfigurationParams {
        settings: json!({"kagari": {"lintEnabled": false}}),
    });
    assert_eq!(client.wait_diagnostics(&uri, 1).diagnostics, sema);
    client.notify::<DidChangeConfiguration>(DidChangeConfigurationParams {
        settings: json!({"kagari": {"lintEnabled": true}}),
    });
    let restored = client.wait_diagnostics(&uri, 1);
    assert_eq!(restored, merged);
    assert!(
        client
            .shutdown()
            .iter()
            .all(|publication| publication.uri == uri)
    );
}
