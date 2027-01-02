//! Shared client negotiation, versioned edits and completed semantic checks.

use super::{Hooks, Scratch, TestLspClient, code_of, file_uri, find_range};
use lsp_types::{ClientCapabilities, CodeAction, DocumentChanges, OneOf, TextEdit, Uri};
use serde_json::{from_value, json};

pub(super) fn capabilities(versioned: bool, data: bool) -> ClientCapabilities {
    from_value(json!({
        "workspace": {"workspaceEdit": {"documentChanges": versioned}},
        "textDocument": {"codeAction": {"dataSupport": data, "resolveSupport": {"properties": ["edit"]}}}
    }))
    .unwrap()
}

pub(super) fn local_edits(action: CodeAction, file: &Uri, version: i32) -> Vec<TextEdit> {
    let edit = action.edit.unwrap();
    assert!(edit.changes.is_none());
    let Some(DocumentChanges::Edits(documents)) = edit.document_changes else {
        panic!("expected documentChanges")
    };
    let [document] = documents.try_into().expect("only the open input");
    assert_eq!(document.text_document.uri.as_str(), file.as_str());
    assert_eq!(document.text_document.version, Some(version));
    document
        .edits
        .into_iter()
        .map(|edit| match edit {
            OneOf::Left(edit) => edit,
            OneOf::Right(_) => panic!("unexpected annotated edit"),
        })
        .collect()
}

pub(super) fn open(scratch: &Scratch, text: &str) -> (TestLspClient, Uri) {
    let root = scratch.package("locals", text);
    let file = file_uri(&root.join("root.kgr"));
    let mut client = TestLspClient::start_with_capabilities(
        &scratch.0,
        &[&root],
        Hooks::default(),
        capabilities(true, true),
    );
    client.open(&file, 1, text);
    checked(&mut client, &file, 1, text);
    (client, file)
}

pub(super) fn checked(client: &mut TestLspClient, file: &Uri, version: i32, text: &str) {
    // Empty clears are not evidence that the edited snapshot finished checking.
    let publication = client.wait_diagnostics(file, version);
    let sentinel = find_range(text, "sentinel");
    assert!(
        publication
            .diagnostics
            .iter()
            .all(|d| d.source.as_deref() == Some("kagari-lint"))
            && publication
                .diagnostics
                .iter()
                .any(|d| d.range == sentinel && code_of(d, "unused_parameter")),
        "{publication:?}"
    );
}
