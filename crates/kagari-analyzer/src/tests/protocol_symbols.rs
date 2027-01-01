use super::harness::{Gate, Scratch, TestLspClient, file_uri, folder};
use crate::main_loop::Hooks;
use lsp_types::{
    DidChangeTextDocumentParams, DidChangeWorkspaceFoldersParams, DidCloseTextDocumentParams,
    Location, Position, Range, SymbolInformation, TextDocumentContentChangeEvent,
    TextDocumentIdentifier, VersionedTextDocumentIdentifier, WorkspaceFoldersChangeEvent,
    WorkspaceSymbolParams, WorkspaceSymbolResponse,
    notification::{DidChangeTextDocument, DidChangeWorkspaceFolders, DidCloseTextDocument},
    request::WorkspaceSymbolRequest,
};
use std::{fs, sync::Arc};

const WORKSPACE: &str = include_str!("../../tests/fixtures/lsp/workspace-symbols.kgr");

fn search(client: &mut TestLspClient, query: &str) -> Vec<SymbolInformation> {
    let result = client
        .roundtrip::<WorkspaceSymbolRequest>(WorkspaceSymbolParams {
            query: query.into(),
            ..Default::default()
        })
        .unwrap();
    match result {
        Some(WorkspaceSymbolResponse::Flat(entries)) => entries,
        other => panic!("expected flat workspace symbols: {other:?}"),
    }
}

#[test]
fn workspace_symbols_follow_discovery_edits_and_detachment_without_sema() {
    let workspace = Scratch::new();
    let root = workspace.package("symbols", WORKSPACE);
    let file = file_uri(&root.join("root.kgr"));
    let (sema, hold_sema) = Gate::new("semantic coordinator paused");
    let mut client = TestLspClient::start(
        &workspace.0,
        &[&root],
        Hooks {
            build: Some(Arc::new(move |_, _| hold_sema())),
            ..Hooks::default()
        },
    );
    sema.wait();

    let symbols = search(&mut client, "rmenu");
    assert_eq!(
        symbols
            .iter()
            .map(|symbol| symbol.name.as_str())
            .collect::<Vec<_>>(),
        ["retry_menu", "render_menu"],
    );
    let retry = Range::new(Position::new(1, 7), Position::new(1, 17));
    assert_eq!(symbols[0].location, Location::new(file.clone(), retry));
    assert_eq!(symbols[0].container_name.as_deref(), Some("symbols::menu"));
    assert_eq!(search(&mut client, "symbols::menu::rmenu"), &symbols[..1]);
    assert_eq!(search(&mut client, "menu::"), &symbols[..1]);
    assert!(search(&mut client, "other::menu::rmenu").is_empty());
    assert!(search(&mut client, "internal_menu").is_empty());

    client.open(&file, 1, WORKSPACE);
    client.notify::<DidChangeTextDocument>(DidChangeTextDocumentParams {
        text_document: VersionedTextDocumentIdentifier::new(file.clone(), 2),
        content_changes: vec![TextDocumentContentChangeEvent {
            range: Some(retry),
            range_length: None,
            text: "show_menu".into(),
        }],
    });
    assert!(search(&mut client, "retry_menu").is_empty());
    let shown = search(&mut client, "show_menu");
    assert_eq!(shown.len(), 1);
    assert_eq!(
        shown[0].location,
        Location::new(
            file.clone(),
            Range::new(Position::new(1, 7), Position::new(1, 16))
        )
    );

    client.notify::<DidCloseTextDocument>(DidCloseTextDocumentParams {
        text_document: TextDocumentIdentifier::new(file),
    });
    client.notify::<DidChangeWorkspaceFolders>(DidChangeWorkspaceFoldersParams {
        event: WorkspaceFoldersChangeEvent {
            added: vec![],
            removed: vec![folder(&root)],
        },
    });
    assert!(search(&mut client, "rmenu").is_empty());
    sema.release();
    client.shutdown();
}

#[test]
fn qualified_search_distinguishes_receivers_and_orders_member_dependency_library() {
    let workspace = Scratch::new();
    let receiver = include_str!("../../tests/fixtures/lsp/workspace-receivers.kgr");
    let app = workspace.package("ui", receiver);
    let dependency = workspace.package("support", "pub fn len() {}\n");
    let path = app.join("Kagari.toml");
    let manifest = fs::read_to_string(&path).unwrap();
    fs::write(
        path,
        format!(
            "{manifest}[dependencies]\nToolKit = {{ package = 'support', path = '../support' }}\n"
        ),
    )
    .unwrap();
    let mut client = TestLspClient::start(&workspace.0, &[&app], Hooks::default());
    let other = file_uri(&dependency.join("root.kgr"));
    // Let initial discovery bind the external dependency before didOpen refreshes it.
    let unopened = search(&mut client, "toolkit::LEN");
    assert_eq!(unopened.len(), 1);
    assert_eq!(unopened[0].location.uri, other);
    client.open(&other, 1, "pub fn len() {}\n");

    let found = search(&mut client, "len");
    let [left, right, external, rest @ ..] = found.as_slice() else {
        panic!("{found:?}");
    };
    assert_eq!(left.container_name.as_deref(), Some("ui::left::Item"));
    assert_eq!(right.container_name.as_deref(), Some("ui::right::Item"));
    assert_eq!(left.location.uri, file_uri(&app.join("root.kgr")));
    assert_ne!(left.location.range, right.location.range);
    assert_eq!(external.location.uri, other);
    assert_eq!(external.container_name.as_deref(), Some("support"));
    assert_eq!(search(&mut client, "toolkit::LEN"), &found[2..3]);
    assert_eq!(search(&mut client, "ui::right::Item::ln"), &found[1..2]);
    assert!(search(&mut client, "ui::Item::len").is_empty());
    assert!(rest.iter().any(|symbol| {
        symbol.name == "len"
            && symbol.container_name.as_deref() == Some("std::collections::sequence::vec::Vec")
    }));
    client.shutdown();
}

#[test]
fn workspace_symbols_return_the_best_two_hundred_matches() {
    let workspace = Scratch::new();
    let source: String = (0..210)
        .map(|n| format!("fn search_{n:03}() {{}}\n"))
        .collect();
    let uri = "untitled:workspace-symbols.kgr".parse().unwrap();
    let mut client = TestLspClient::start(&workspace.0, &[], Hooks::default());
    client.open(&uri, 1, &source);
    let symbols = search(&mut client, "search");
    assert_eq!(symbols.len(), 200);
    assert_eq!(symbols[0].name, "search_000");
    assert_eq!(symbols[199].name, "search_199");
    assert_eq!(symbols[199].location.range.start, Position::new(199, 3));
    client.shutdown();
}
