//! The hierarchy wire methods share checked edges across workspace selections.

use super::harness::{Scratch, TestLspClient, definition_at, file_uri};
use crate::main_loop::Hooks;
use lsp_types::{
    CallHierarchyIncomingCallsParams, CallHierarchyItem, CallHierarchyOutgoingCallsParams,
    CallHierarchyPrepareParams, GotoDefinitionResponse, Position, Range, SymbolKind,
    TextDocumentIdentifier, TextDocumentPositionParams, TypeHierarchyItem,
    TypeHierarchyPrepareParams, TypeHierarchySubtypesParams, TypeHierarchySupertypesParams, Uri,
    request::{
        CallHierarchyIncomingCalls, CallHierarchyOutgoingCalls, CallHierarchyPrepare,
        GotoTypeDefinition, TypeHierarchyPrepare, TypeHierarchySubtypes, TypeHierarchySupertypes,
    },
};
use std::fs;

const API: &str = include_str!("../../tests/fixtures/lsp/hierarchy/api.kgr");
const APP: &str = include_str!("../../tests/fixtures/lsp/hierarchy/app.kgr");

struct Fixture {
    scratch: Scratch,
    api_file: Uri,
    app_file: Uri,
}

impl Fixture {
    fn new() -> Self {
        let scratch = Scratch::new();
        let api = scratch.package("api", API);
        let app = scratch.package("app", APP);
        fs::write(
            scratch.0.join("Kagari.toml"),
            "[workspace]\nmembers = ['api', 'app']\n",
        )
        .unwrap();
        let manifest = app.join("Kagari.toml");
        let base = fs::read_to_string(&manifest).unwrap();
        fs::write(
            manifest,
            format!("{base}[dependencies]\napi = {{ path = '../api' }}\n"),
        )
        .unwrap();
        Self {
            scratch,
            api_file: file_uri(&api.join("root.kgr")),
            app_file: file_uri(&app.join("root.kgr")),
        }
    }

    fn client(&self) -> TestLspClient {
        let client = TestLspClient::start(&self.scratch.0, &[&self.scratch.0], Hooks::default());
        client.open(&self.api_file, 1, API);
        client.open(&self.app_file, 1, APP);
        client
    }
}

fn position(text: &str, byte: usize) -> Position {
    let prefix = &text[..byte];
    let line = prefix.bytes().filter(|&byte| byte == b'\n').count();
    let column = prefix.rsplit('\n').next().unwrap().encode_utf16().count();
    Position::new(line.try_into().unwrap(), column.try_into().unwrap())
}

fn location(uri: &Uri, text: &str, spelling: &str) -> TextDocumentPositionParams {
    TextDocumentPositionParams::new(
        TextDocumentIdentifier::new(uri.clone()),
        position(text, text.find(spelling).unwrap()),
    )
}

fn prepare_call(client: &mut TestLspClient, at: TextDocumentPositionParams) -> CallHierarchyItem {
    let items = client
        .roundtrip::<CallHierarchyPrepare>(CallHierarchyPrepareParams {
            text_document_position_params: at,
            work_done_progress_params: Default::default(),
        })
        .unwrap()
        .expect("prepared call item");
    let [item] = items.try_into().expect("one call declaration");
    item
}

fn prepare_type(client: &mut TestLspClient, at: TextDocumentPositionParams) -> TypeHierarchyItem {
    let items = client
        .roundtrip::<TypeHierarchyPrepare>(TypeHierarchyPrepareParams {
            text_document_position_params: at,
            work_done_progress_params: Default::default(),
        })
        .unwrap()
        .expect("prepared type item");
    let [item] = items.try_into().expect("one type declaration");
    item
}

fn incoming(item: CallHierarchyItem) -> CallHierarchyIncomingCallsParams {
    CallHierarchyIncomingCallsParams {
        item,
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
    }
}

fn outgoing(item: CallHierarchyItem) -> CallHierarchyOutgoingCallsParams {
    CallHierarchyOutgoingCallsParams {
        item,
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
    }
}

#[test]
fn call_hierarchy_combines_consumer_calls_and_implicit_fn_dispatch() {
    let fixture = Fixture::new();
    let mut client = fixture.client();

    let target = prepare_call(&mut client, location(&fixture.api_file, API, "target()"));
    assert_eq!(target.uri, fixture.api_file);
    assert_eq!(target.detail.as_deref(), Some("api"));
    assert_eq!(target.kind, SymbolKind::FUNCTION);
    let mut returned = target.clone();
    returned.uri = fixture.app_file.clone();
    assert!(
        client
            .roundtrip::<CallHierarchyIncomingCalls>(incoming(returned.clone()))
            .unwrap()
            .is_none()
    );
    // VS Code re-encodes file URIs. Use a filename escape to exercise the
    // same identity check even on hosts without a drive letter.
    returned.uri = target
        .uri
        .as_str()
        .replace("root.kgr", "%72oot.kgr")
        .parse()
        .unwrap();
    assert_ne!(returned.uri.as_str(), target.uri.as_str());
    let callers = client
        .roundtrip::<CallHierarchyIncomingCalls>(incoming(returned))
        .unwrap()
        .unwrap();
    let [caller] = callers.as_slice() else {
        panic!("value reference must not be an incoming call: {callers:?}");
    };
    assert_eq!(caller.from.name, "real_caller");
    assert_eq!(caller.from.uri, fixture.app_file);
    assert_eq!(caller.from.detail.as_deref(), Some("app"));
    let expected: Vec<_> = APP
        .match_indices("aliased()")
        .map(|(start, call)| Range::new(position(APP, start), position(APP, start + call.len())))
        .collect();
    assert_eq!(caller.from_ranges, expected);
    let callees = client
        .roundtrip::<CallHierarchyOutgoingCalls>(outgoing(caller.from.clone()))
        .unwrap()
        .unwrap();
    let [callee] = callees.as_slice() else {
        panic!("two calls must group under their single target");
    };
    assert_eq!(callee.to.name, target.name);
    assert_eq!(callee.to.uri, target.uri);
    assert_eq!(callee.to.selection_range, target.selection_range);
    assert_eq!(callee.from_ranges, expected);

    let local = prepare_call(
        &mut client,
        location(&fixture.app_file, APP, "local_target()"),
    );
    assert_eq!(local.name, "local_target");
    assert!(
        client
            .roundtrip::<CallHierarchyIncomingCalls>(incoming(local))
            .unwrap()
            .unwrap()
            .is_empty()
    );

    let invoke = prepare_call(&mut client, location(&fixture.app_file, APP, "invoke<F>"));
    let implicit = client
        .roundtrip::<CallHierarchyOutgoingCalls>(outgoing(invoke.clone()))
        .unwrap()
        .unwrap();
    let [edge] = implicit.as_slice() else {
        panic!("expected a single Fn::call edge: {implicit:?}");
    };
    assert_eq!(edge.to.name, "call");
    assert_eq!(edge.to.kind, SymbolKind::METHOD);
    assert_eq!(edge.to.detail.as_deref(), Some("core::ops"));
    assert_ne!(edge.to.uri, fixture.app_file);
    let from_site = prepare_call(&mut client, location(&fixture.app_file, APP, "f(21)"));
    assert_eq!(from_site.uri, edge.to.uri);
    assert_eq!(from_site.selection_range, edge.to.selection_range);
    let start = APP.find("f(21)").unwrap();
    let range = Range::new(position(APP, start), position(APP, start + 5));
    assert_eq!(edge.from_ranges, [range]);
    let callers = client
        .roundtrip::<CallHierarchyIncomingCalls>(incoming(from_site))
        .unwrap()
        .unwrap();
    assert!(callers.iter().any(|call| call.from.name == invoke.name
        && call.from.uri == invoke.uri
        && call.from_ranges == [range]));

    let value = location(&fixture.app_file, APP, "aliased)(42)");
    let destination = client
        .definition(&fixture.app_file, value.position)
        .unwrap();
    assert_eq!(destination.uri, target.uri);
    assert_eq!(destination.range, target.selection_range);
    let argument = prepare_call(&mut client, value);
    assert_eq!(argument.uri, target.uri);
    assert_eq!(argument.selection_range, target.selection_range);

    client.change(&fixture.api_file, 2, &format!("\n{API}"));
    assert!(
        client
            .roundtrip::<CallHierarchyIncomingCalls>(incoming(target))
            .unwrap()
            .is_none()
    );
    client.shutdown();
}

#[test]
fn type_hierarchy_resolves_cross_package_subtraits_and_nominal_implementors() {
    let fixture = Fixture::new();
    let mut client = fixture.client();

    let parent = prepare_type(&mut client, location(&fixture.api_file, API, "Parent {}"));
    assert_eq!(parent.uri, fixture.api_file);
    assert_eq!(parent.detail.as_deref(), Some("api"));
    assert_eq!(parent.kind, SymbolKind::INTERFACE);
    let children = client
        .roundtrip::<TypeHierarchySubtypes>(TypeHierarchySubtypesParams {
            item: parent.clone(),
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        })
        .unwrap()
        .unwrap();
    let mut names: Vec<_> = children.iter().map(|item| item.name.as_str()).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        ["Child", "Handle", "NativeRecord", "Shade", "Worker"]
    );

    let handle = children.iter().find(|item| item.name == "Handle").unwrap();
    let worker = children.iter().find(|item| item.name == "Worker").unwrap();
    for (spelling, expected) in [
        ("Alias =", handle),
        ("Alias)", handle),
        ("parameter:", handle),
        ("Alias {", handle),
        ("local =", handle),
        ("local }", handle),
        ("item: local", handle),
        ("item: extracted", handle),
        ("extracted }", handle),
        ("item;", handle),
        ("Active::color", worker),
    ] {
        let value = location(&fixture.app_file, APP, spelling);
        let result = client
            .roundtrip::<GotoTypeDefinition>(definition_at(&fixture.app_file, value.position))
            .unwrap()
            .unwrap();
        let GotoDefinitionResponse::Scalar(site) = result else {
            panic!("one nominal type for {spelling}");
        };
        assert_eq!(site.uri, expected.uri, "{spelling}");
        assert_eq!(site.range, expected.selection_range, "{spelling}");
        let root = prepare_type(&mut client, value);
        assert_eq!(root.uri, expected.uri);
        assert_eq!(root.selection_range, expected.selection_range);
    }

    let keyword = location(&fixture.app_file, APP, "val local =");
    assert!(
        client
            .roundtrip::<GotoTypeDefinition>(definition_at(&fixture.app_file, keyword.position))
            .unwrap()
            .is_none()
    );

    for child in &children {
        match child.name.as_str() {
            "Child" => assert_eq!(
                (child.kind, &child.uri),
                (SymbolKind::INTERFACE, &fixture.app_file)
            ),
            "Handle" | "NativeRecord" => assert_eq!(
                (child.kind, &child.uri),
                (SymbolKind::STRUCT, &fixture.api_file)
            ),
            "Shade" => assert_eq!(
                (child.kind, &child.uri),
                (SymbolKind::ENUM, &fixture.app_file)
            ),
            "Worker" => assert_eq!(
                (child.kind, &child.uri),
                (SymbolKind::STRUCT, &fixture.app_file)
            ),
            name => panic!("unexpected child {name}"),
        }
        let parents = client
            .roundtrip::<TypeHierarchySupertypes>(TypeHierarchySupertypesParams {
                item: child.clone(),
                work_done_progress_params: Default::default(),
                partial_result_params: Default::default(),
            })
            .unwrap()
            .unwrap();
        let [higher] = parents.as_slice() else {
            panic!("one direct parent for {}", child.name);
        };
        assert_eq!(
            (&higher.uri, higher.selection_range),
            (&parent.uri, parent.selection_range)
        );
    }
    client.shutdown();
}
