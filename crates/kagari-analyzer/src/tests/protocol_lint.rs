use super::harness::{Scratch, TestLspClient, file_uri};
use lsp_types::{DidChangeConfigurationParams, Position, notification::DidChangeConfiguration};
use serde_json::json;
use std::fs;

const ROOT: &str = include_str!("../../tests/fixtures/lsp-lint-root.kgr");
const CHILD: &str = include_str!("../../tests/fixtures/lsp-lint-child.kgr");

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
