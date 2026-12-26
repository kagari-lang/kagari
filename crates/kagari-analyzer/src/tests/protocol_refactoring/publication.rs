//! Freeze each operation after admission, not at an arbitrary transport delay.

use super::*;
use crate::{
    main_loop::Hooks,
    tests::harness::{Gate, folder},
};
use lsp_server::{ErrorCode, RequestId};
use lsp_types::{
    ClientCapabilities, DidChangeWorkspaceFoldersParams, DocumentChanges, OneOf,
    WorkspaceFoldersChangeEvent, notification::DidChangeWorkspaceFolders,
};
use serde_json::{from_value, json};
use std::sync::Arc;

pub(super) fn capabilities(versioned: bool) -> ClientCapabilities {
    from_value(json!({"workspace":{"workspaceEdit":{"documentChanges":versioned}}})).unwrap()
}

pub(super) fn ready(client: &mut TestLspClient) {
    client
        .roundtrip::<WorkspaceSymbolRequest>(WorkspaceSymbolParams {
            query: "entry".into(),
            ..Default::default()
        })
        .unwrap();
}

pub(super) fn edits(edit: &WorkspaceEdit, uri: &Uri, version: Option<i32>) -> Vec<TextEdit> {
    assert!(edit.changes.is_none());
    let Some(DocumentChanges::Edits(documents)) = &edit.document_changes else {
        panic!("expected documentChanges: {edit:?}")
    };
    let mut matching = documents
        .iter()
        .filter(|doc| doc.text_document.uri.as_str() == uri.as_str());
    let document = matching
        .next()
        .unwrap_or_else(|| panic!("missing {uri:?} in {edit:?}"));
    assert!(matching.next().is_none());
    assert_eq!(document.text_document.version, version);
    document
        .edits
        .iter()
        .map(|edit| {
            let OneOf::Left(edit) = edit else {
                panic!("unexpected annotated edit")
            };
            edit.clone()
        })
        .collect()
}

#[derive(Clone, Copy)]
enum Operation {
    Symbol,
    File,
}

#[derive(Clone, Copy)]
enum Change {
    Advance,
    Reopen,
    Open,
    Detach,
    DestinationCreated,
    NestedCreated,
}

#[test]
fn both_rename_paths_publish_only_against_admitted_document_lifetimes() {
    for operation in [Operation::Symbol, Operation::File] {
        for (change, versioned) in [
            (Change::Advance, true),
            (Change::Advance, false),
            (Change::Reopen, true),
            (Change::Open, true),
            (Change::Detach, true),
        ] {
            publication(operation, change, versioned);
        }
    }
    publication(Operation::File, Change::DestinationCreated, true);
    publication(Operation::File, Change::NestedCreated, true);
}

fn publication(operation: Operation, change: Change, versioned: bool) {
    let project = Project::new();
    let lib = file_uri(&project.lib.join("root.kgr"));
    let open: Uri = lib
        .as_str()
        .replace(
            "root.kgr",
            if cfg!(windows) {
                "%52oot.kgr"
            } else {
                "%72oot.kgr"
            },
        )
        .parse()
        .unwrap();
    let (gate, hold) = Gate::new("rename admitted before client change");
    let id = RequestId::from(9001);
    let watch = id.clone();
    let mut client = TestLspClient::start_with_capabilities(
        &project.scratch.0,
        &[&project.app],
        Hooks {
            request: Some(Arc::new(move |id, _| {
                if *id == watch {
                    hold()
                }
            })),
            ..Default::default()
        },
        capabilities(versioned),
    );
    ready(&mut client);
    client.open(&open, 7, LIB);
    match operation {
        Operation::Symbol => client.request_with_id::<Rename>(
            id.clone(),
            rename_params(text_position(&project.math, MATH, "sum()"), "total"),
        ),
        Operation::File => client.request_with_id::<WillRenameFiles>(
            id.clone(),
            file_rename(&project.math, &file_uri(&project.lib.join("calc.kgr"))),
        ),
    }
    gate.wait();
    match change {
        Change::Advance => client.change(&open, 8, LIB),
        Change::Reopen => {
            client.close(&open);
            client.open(&open, 7, LIB);
        }
        Change::Open => client.open(&project.app_file, 1, APP),
        Change::Detach => {
            client.notify::<DidChangeWorkspaceFolders>(DidChangeWorkspaceFoldersParams {
                event: WorkspaceFoldersChangeEvent {
                    added: vec![],
                    removed: vec![folder(&project.app)],
                },
            })
        }
        Change::DestinationCreated | Change::NestedCreated => {
            // The external destination isn't a member or even a missing lookup.
            let destination = project
                .lib
                .join(if matches!(change, Change::NestedCreated) {
                    fs::create_dir(project.lib.join("calc")).unwrap();
                    if cfg!(windows) {
                        "Calc/MOD.kgr"
                    } else {
                        "calc/mod.kgr"
                    }
                } else if cfg!(windows) {
                    "Calc.kgr"
                } else {
                    "calc.kgr"
                });
            fs::write(&destination, MATH).unwrap();
            client.notify::<DidChangeWatchedFiles>(DidChangeWatchedFilesParams {
                changes: vec![FileEvent::new(
                    file_uri(&destination),
                    FileChangeType::CREATED,
                )],
            });
        }
    }
    client.fence();
    gate.release();
    let reply = client.response(&id);
    if versioned && matches!(change, Change::Advance) {
        let reply = reply.unwrap();
        let closed = reply["documentChanges"]
            .as_array()
            .unwrap()
            .iter()
            .find(|edit| edit["textDocument"]["uri"] == project.app_file.as_str())
            .unwrap();
        assert_eq!(
            closed["textDocument"].get("version"),
            Some(&serde_json::Value::Null)
        );
        let edit: WorkspaceEdit = from_value(reply).unwrap();
        let changed = apply(LIB, &edits(&edit, &open, Some(7)));
        let app = apply(APP, &edits(&edit, &project.app_file, None));
        match operation {
            Operation::Symbol => {
                assert_eq!(changed, LIB.replace("::sum as", "::total as"));
                assert_eq!(app, APP.replace("sum()", "total()"));
            }
            Operation::File => {
                assert_eq!(changed, LIB.replace("math", "calc"));
                assert_eq!(app, APP.replace("lib::math", "lib::calc"));
            }
        }
    } else {
        assert_eq!(reply.unwrap_err().code, ErrorCode::ContentModified as i32);
    }
    client.shutdown();
}
