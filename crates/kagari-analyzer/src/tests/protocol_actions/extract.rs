//! Exercise local refactors through admission, deferred replay and publication.

use super::{actions, apply, find_range};
use crate::{
    main_loop::Hooks,
    protocol::local_file_path,
    tests::harness::{Gate, Scratch, TestLspClient, file_uri, folder},
};
use lsp_server::{ErrorCode, RequestId};
use lsp_types::{
    ClientCapabilities, CodeAction, CodeActionKind, DidChangeWorkspaceFoldersParams,
    DocumentChanges, OneOf, Range, TextEdit, Uri, WorkspaceFoldersChangeEvent,
    notification::DidChangeWorkspaceFolders, request::CodeActionResolveRequest,
};
use serde_json::{from_value, json};
use std::{slice, sync::Arc};

const INPUT: &str = include_str!("../../../tests/fixtures/lsp/protocol-extract.kgr");
const PRODUCT: &str = "price * count";
const EXTRACT: CodeActionKind = CodeActionKind::REFACTOR_EXTRACT;
const INLINE: CodeActionKind = CodeActionKind::REFACTOR_INLINE;

fn capabilities(versioned: bool, data: bool) -> ClientCapabilities {
    from_value(json!({
        "workspace": {"workspaceEdit": {"documentChanges": versioned}},
        "textDocument": {"codeAction": {"dataSupport": data, "resolveSupport": {"properties": ["edit"]}}}
    }))
    .unwrap()
}

fn offered(client: &mut TestLspClient, file: &Uri) -> CodeAction {
    let [action] = actions(client, file, find_range(INPUT, PRODUCT), vec![], EXTRACT)
        .try_into()
        .expect("one extraction");
    assert_eq!(action.title, "Extract variable");
    assert_eq!(action.kind, Some(EXTRACT));
    assert_ne!(action.is_preferred, Some(true));
    assert!(action.command.is_none());
    action
}

fn local_edits(action: CodeAction, file: &Uri, version: i32) -> Vec<TextEdit> {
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

fn applied(action: CodeAction, file: &Uri, version: i32) -> String {
    let edits = local_edits(action, file, version);
    let [_, replace] = edits.as_slice() else {
        panic!("expected insertion and replacement: {edits:?}")
    };
    assert_eq!(replace.range, find_range(INPUT, PRODUCT));
    assert_eq!(replace.new_text, "extracted");
    let edited = apply(INPUT, edits);
    assert_eq!(
        edited,
        INPUT.replace(
            "return price * count",
            "val extracted = price * count;\n    return extracted"
        )
    );
    edited
}

#[test]
fn extract_and_inline_round_trip_through_the_exact_open_uri_and_selection() {
    let scratch = Scratch::new();
    let root = scratch.package("extract", INPUT);
    let alias = file_uri(&root.join("root.kgr"));
    let open: Uri = alias
        .as_str()
        .replace("root.kgr", "%72oot.kgr")
        .parse()
        .unwrap();
    assert_ne!(open.as_str(), alias.as_str());
    assert_eq!(local_file_path(&open), local_file_path(&alias));
    let mut client = TestLspClient::start_with_capabilities(
        &scratch.0,
        &[&root],
        Hooks::default(),
        capabilities(true, true),
    );
    client.open(&open, 7, INPUT);
    let action = offered(&mut client, &open);
    assert!(action.edit.is_none());
    assert_eq!(action.data.as_ref().unwrap()["uri"], open.as_str());
    let selection = find_range(INPUT, PRODUCT);
    for only in [None, Some(CodeActionKind::REFACTOR)] {
        assert_eq!(
            actions(&mut client, &open, selection, vec![], only),
            slice::from_ref(&action)
        );
    }
    assert!(
        actions(
            &mut client,
            &open,
            selection,
            vec![],
            CodeActionKind::REFACTOR_REWRITE
        )
        .is_empty()
    );

    // Both ranges select the same expression and produce byte-identical edits.
    let [padded] = actions(
        &mut client,
        &open,
        find_range(INPUT, " price * count "),
        vec![],
        EXTRACT,
    )
    .try_into()
    .unwrap();
    let mut moved = action.clone();
    moved.data.as_mut().unwrap()["selector"] = padded.data.unwrap()["selector"].clone();
    let mut redirected = action.clone();
    redirected.data.as_mut().unwrap()["uri"] = json!(alias);
    for changed in [moved, redirected] {
        let error = client
            .roundtrip::<CodeActionResolveRequest>(changed)
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::RequestFailed as i32);
    }
    let resolved = client
        .roundtrip::<CodeActionResolveRequest>(action)
        .unwrap();
    let edited = applied(resolved, &open, 7);
    client.change(&open, 8, &edited);
    let checked = client.wait_publication(|p| p.uri == open && p.version == Some(8));
    assert!(checked.diagnostics.is_empty(), "{checked:?}");
    inline_extracted(&mut client, &open, &edited);
    client.shutdown();
}

fn inline_extracted(client: &mut TestLspClient, file: &Uri, edited: &str) {
    let declaration = find_range(edited, "extracted");
    let read = find_range(edited, "return extr").end;
    let caret = Range::new(read, read);
    let [inline] = actions(client, file, declaration, vec![], INLINE)
        .try_into()
        .unwrap();
    assert_eq!(inline.title, "Inline variable");
    assert_eq!(inline.kind, Some(INLINE));
    assert_ne!(inline.is_preferred, Some(true));
    assert!(inline.edit.is_none() && inline.command.is_none());
    let [from_read] = actions(client, file, caret, vec![], CodeActionKind::REFACTOR)
        .try_into()
        .unwrap();
    assert_eq!(from_read.kind, Some(INLINE));
    assert_ne!(inline.data, from_read.data);
    assert!(actions(client, file, declaration, vec![], EXTRACT).is_empty());
    assert!(actions(client, file, find_range(edited, "extract"), vec![], INLINE).is_empty());

    let resolved = client
        .roundtrip::<CodeActionResolveRequest>(inline.clone())
        .unwrap();
    let mut injected = from_read.clone();
    injected.edit = resolved.edit.clone();
    let mut relabeled = inline;
    relabeled.kind = Some(EXTRACT);
    for changed in [injected, relabeled] {
        let error = client
            .roundtrip::<CodeActionResolveRequest>(changed)
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::RequestFailed as i32);
    }
    let read_edit = client
        .roundtrip::<CodeActionResolveRequest>(from_read)
        .unwrap();
    assert_eq!(read_edit.edit, resolved.edit);
    let restored = apply(edited, local_edits(read_edit, file, 8));
    assert_eq!(restored, INPUT);
    client.change(file, 9, &restored);
    let checked = client.wait_publication(|p| &p.uri == file && p.version == Some(9));
    assert!(checked.diagnostics.is_empty(), "{checked:?}");

    // The same read still occupies the caret, but the binding now has two uses.
    client.change(file, 10, &edited.replace("+ fee", "+ extracted + fee"));
    let twice = client.wait_publication(|p| &p.uri == file && p.version == Some(10));
    assert!(twice.diagnostics.is_empty(), "{twice:?}");
    assert!(actions(client, file, caret, vec![], INLINE).is_empty());
}

#[test]
fn extract_requires_document_changes_but_not_lazy_resolution() {
    let scratch = Scratch::new();
    let root = scratch.package("extract", INPUT);
    let file = file_uri(&root.join("root.kgr"));
    for versioned in [false, true] {
        let mut client = TestLspClient::start_with_capabilities(
            &scratch.0,
            &[&root],
            Hooks::default(),
            capabilities(versioned, !versioned),
        );
        client.open(&file, 11, INPUT);
        if versioned {
            let action = offered(&mut client, &file);
            assert!(action.data.is_none());
            applied(action, &file, 11);
            client.close(&file);
        }
        assert!(
            actions(
                &mut client,
                &file,
                find_range(INPUT, PRODUCT),
                vec![],
                EXTRACT
            )
            .is_empty()
        );
        client.shutdown();
    }
}

#[test]
fn extract_rejects_same_text_advance_reopen_and_owner_loss_during_resolve() {
    let scratch = Scratch::new();
    let root = scratch.package("extract", INPUT);
    let file = file_uri(&root.join("root.kgr"));
    let (gate, hold) = Gate::new("extract resolved against the original owner");
    let id = RequestId::from(9001);
    let watch = id.clone();
    let mut client = TestLspClient::start_with_capabilities(
        &scratch.0,
        &[&root],
        Hooks {
            request: Some(Arc::new(move |id, _| {
                if *id == watch {
                    hold();
                }
            })),
            ..Default::default()
        },
        capabilities(true, true),
    );
    client.open(&file, 7, INPUT);
    let old = offered(&mut client, &file);
    client.change(&file, 8, INPUT);
    let advanced = client
        .roundtrip::<CodeActionResolveRequest>(old)
        .unwrap_err();
    assert!(advanced.message.contains("stale"), "{advanced:?}");
    let before_close = offered(&mut client, &file);
    client.close(&file);
    client.open(&file, 8, INPUT);
    let reopened = client
        .roundtrip::<CodeActionResolveRequest>(before_close)
        .unwrap_err();
    assert_eq!(reopened.code, ErrorCode::RequestFailed as i32);

    let fresh = offered(&mut client, &file);
    client.request_with_id::<CodeActionResolveRequest>(id.clone(), fresh.clone());
    gate.wait();
    client.notify::<DidChangeWorkspaceFolders>(DidChangeWorkspaceFoldersParams {
        event: WorkspaceFoldersChangeEvent {
            added: vec![],
            removed: vec![folder(&root)],
        },
    });
    client.fence();
    gate.release();
    assert_eq!(
        client.response(&id).unwrap_err().code,
        ErrorCode::ContentModified as i32
    );
    // The loose file still admits the same edit, but not the package's offer.
    let loose = offered(&mut client, &file);
    let stale = client
        .roundtrip::<CodeActionResolveRequest>(fresh)
        .unwrap_err();
    assert!(stale.message.contains("stale"), "{stale:?}");
    let resolved = client.roundtrip::<CodeActionResolveRequest>(loose).unwrap();
    applied(resolved, &file, 8);
    client.shutdown();
}
