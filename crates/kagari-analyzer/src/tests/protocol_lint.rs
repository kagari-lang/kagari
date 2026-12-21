use super::harness::{Scratch, TestLspClient, file_uri};
use lsp_types::{
    Diagnostic, DidChangeConfigurationParams, DidChangeWatchedFilesParams, FileChangeType,
    FileEvent, NumberOrString, Position, Range,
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
    let mut client = TestLspClient::start(&scratch.0, &[&root], Default::default());
    client.open(&uri, 1, CHILD);

    let merged = client.wait_diagnostics(&uri, 1);
    let lint = merged
        .diagnostics
        .iter()
        .filter(|item| item.source.as_deref() == Some("kagari-lint"))
        .collect::<Vec<_>>();
    assert_eq!(lint.len(), 1, "{merged:?}");
    assert!(lint[0].message.contains("visible"));
    assert_eq!(lint[0].range.start, Position::new(3, 8));
    let sema = merged
        .diagnostics
        .into_iter()
        .filter(|item| item.source.as_deref() == Some("kagari"))
        .collect::<Vec<_>>();
    assert!(
        sema.iter()
            .any(|item| item.message.contains("unknown_name"))
    );

    client.notify::<DidChangeConfiguration>(DidChangeConfigurationParams {
        settings: json!({"kagari": {"lintEnabled": false}}),
    });
    assert_eq!(client.wait_diagnostics(&uri, 1).diagnostics, sema);
    client.notify::<DidChangeConfiguration>(DidChangeConfigurationParams {
        settings: json!({"kagari": {"lintEnabled": true}}),
    });
    let restored = client.wait_diagnostics(&uri, 1);
    assert_eq!(restored.diagnostics.len(), sema.len() + 1);
    assert!(
        client
            .shutdown()
            .iter()
            .all(|publication| publication.uri == uri)
    );
}
