//! Live inlay and lazy CodeLens contracts at the running server boundary.

use super::{
    harness::{Gate, Scratch, TestLspClient, file_uri, folder},
    protocol_contexts::{RefreshDeclarations, rules_root},
};
use crate::{
    cli::TraceTarget,
    main_loop::{Hooks, MainLoop},
    state::ServerConfig,
    transport::TraceSink,
};
use kagari_source::{line_index::PositionEncoding, source::SourceFile};
use lsp_server::{Connection, ErrorCode, Message, Notification, Request, RequestId, Response};
use lsp_types::{
    ClientCapabilities, CodeLens, CodeLensParams, DidChangeConfigurationParams,
    DidChangeWorkspaceFoldersParams, DidCloseTextDocumentParams, InlayHint, InlayHintKind,
    InlayHintLabel, InlayHintParams, Location, Position, Range, TextDocumentIdentifier, Uri,
    WorkspaceFoldersChangeEvent,
    notification::{DidChangeConfiguration, DidChangeWorkspaceFolders, DidCloseTextDocument},
    request::{
        CodeLensRefresh, CodeLensRequest, CodeLensResolve, InlayHintRequest,
        InlayHintResolveRequest, Request as RequestMethod,
    },
};
use serde_json::{Value, from_value, json};
use std::{fs, path::Path, process::ExitCode, sync::Arc, thread, time::Duration};

const MAIN: &str = include_str!("../../tests/fixtures/lsp/presentation-main.kgr");

const HINTS: &str = include_str!("../../tests/fixtures/lsp/presentation-hints.kgr");
const ROOT: &str = include_str!("../../tests/fixtures/lsp/presentation-lenses.kgr");
const DOWNSTREAM: &str = include_str!("../../tests/fixtures/lsp/presentation-downstream.kgr");

#[test]
fn inlay_hints_clip_utf16_viewport_and_follow_live_toggles() {
    let scratch = Scratch::new();
    let mut client = TestLspClient::start(&scratch.0, &[], Hooks::default());
    let file: Uri = "untitled:presentation-hints.kgr".parse().unwrap();
    client.open(&file, 1, HINTS);
    let local_line = find_range(HINTS, "val local").start.line;
    let closure_line = find_range(HINTS, "val output").start.line;
    let viewport = Range::new(
        Position::new(local_line, 0),
        Position::new(closure_line, 36),
    );
    let hints = inlay(&mut client, &file, viewport);
    let expected = [
        Position::new(local_line, 13),
        Position::new(closure_line, 14),
        Position::new(closure_line, 35),
    ];
    assert_eq!(
        hints.iter().map(|hint| hint.position).collect::<Vec<_>>(),
        expected
    );
    assert!(
        hints
            .iter()
            .all(|hint| hint.data.is_none() && hint.text_edits.is_none())
    );
    assert!(matches!(&hints[1].label, InlayHintLabel::String(s) if s == ": i32"));
    let location = Location::new(file.clone(), find_range(HINTS, "Sample"));
    for &index in &[0, 2] {
        let InlayHintLabel::LabelParts(parts) = &hints[index].label else {
            panic!("expected clickable type label")
        };
        assert_eq!(parts[0].value, ": ");
        assert!(parts[0].location.is_none());
        assert_eq!(parts[1].value, "Sample");
        assert_eq!(parts[1].location.as_ref(), Some(&location));
    }

    configure(&client, json!({"inlayHints": {"bindingTypes": false}}));
    let hints = inlay(&mut client, &file, viewport);
    assert_eq!(hints.len(), 1);
    assert_eq!(hints[0].position, expected[2]);
    configure(
        &client,
        json!({"inlayHints": {"closureParameterTypes": false}}),
    );
    assert!(inlay(&mut client, &file, viewport).is_empty());

    let arguments = include_str!("../../tests/fixtures/lsp/presentation-arguments.kgr");
    client.change(&file, 2, arguments);
    let digits = find_range(arguments, "22");
    let [amount] = inlay(&mut client, &file, digits).try_into().unwrap();
    assert_eq!(amount.kind, Some(InlayHintKind::PARAMETER));
    assert_eq!(amount.position, digits.start);
    assert!(matches!(amount.label, InlayHintLabel::String(name) if name == "amount:"));
    assert_eq!(amount.padding_right, Some(true));
    assert!(amount.text_edits.is_none());
    configure(&client, json!({"inlayHints": {"parameterNames": false}}));
    assert!(inlay(&mut client, &file, digits).is_empty());
    client.shutdown();
}

#[test]
fn compound_hint_links_resolve_one_insertion_for_the_same_open_version() {
    let scratch = Scratch::new();
    let capabilities = from_value(json!({
        "textDocument": {"inlayHint":{"resolveSupport":{"properties":["textEdits"]}}}
    }))
    .unwrap();
    let mut client =
        TestLspClient::start_with_capabilities(&scratch.0, &[], Hooks::default(), capabilities);
    let file: Uri = "untitled:type-hint.kgr".parse().unwrap();
    client.open(&file, 1, HINTS);
    let viewport = find_range(HINTS, "val pair =");
    let [hint] = inlay(&mut client, &file, viewport).try_into().unwrap();
    assert!(hint.data.is_some() && hint.text_edits.is_none(), "{hint:?}");
    let InlayHintLabel::LabelParts(parts) = &hint.label else {
        panic!("{hint:?}")
    };
    assert_eq!(
        parts.iter().map(|p| p.value.as_str()).collect::<String>(),
        ": (T, [Sample])"
    );
    let links = parts
        .iter()
        .filter_map(|p| Some((p.value.as_str(), p.location.clone()?)))
        .collect::<Vec<_>>();
    assert_eq!(
        links,
        [
            ("T", Location::new(file.clone(), find_range(HINTS, "T"))),
            (
                "Sample",
                Location::new(file.clone(), find_range(HINTS, "Sample"))
            ),
        ]
    );
    let resolved = client
        .roundtrip::<InlayHintResolveRequest>(hint.clone())
        .unwrap();
    let [edit] = resolved.text_edits.unwrap().try_into().unwrap();
    let position = find_range(HINTS, "val pair").end;
    assert_eq!(edit.range, Range::new(position, position));
    assert_eq!(edit.new_text, ": (T, [Sample])");

    let mut tampered = hint.clone();
    tampered.data.as_mut().unwrap()["text"] = json!(": i32");
    assert!(
        client
            .roundtrip::<InlayHintResolveRequest>(tampered)
            .is_err()
    );
    let mut moved = hint.clone();
    moved.position.character += 1;
    assert!(client.roundtrip::<InlayHintResolveRequest>(moved).is_err());
    client.change(&file, 2, HINTS);
    assert!(
        client
            .roundtrip::<InlayHintResolveRequest>(hint.clone())
            .is_err()
    );
    client.notify::<DidCloseTextDocument>(DidCloseTextDocumentParams {
        text_document: TextDocumentIdentifier::new(file.clone()),
    });
    client.open(&file, 1, HINTS);
    let [fresh] = inlay(&mut client, &file, viewport).try_into().unwrap();
    assert!(client.roundtrip::<InlayHintResolveRequest>(hint).is_err());
    assert_eq!(
        client
            .roundtrip::<InlayHintResolveRequest>(fresh)
            .unwrap()
            .text_edits,
        Some(vec![edit])
    );
    client.shutdown();
}

#[test]
fn code_lens_resolves_exact_workspace_counts_and_tracks_config_and_source() {
    let scratch = Scratch::new();
    let root = scratch.package("lenses", ROOT);
    fs::write(root.join("downstream.kgr"), DOWNSTREAM).unwrap();
    let file = file_uri(&root.join("root.kgr"));
    let downstream = file_uri(&root.join("downstream.kgr"));
    let (resolve, hold_resolve) = Gate::new("navigation resolve before runnable config change");
    let mut client = TestLspClient::start_with_capabilities(
        &scratch.0,
        &[&root],
        Hooks {
            request: Some(Arc::new(move |id, _| {
                if *id == RequestId::from(9001) {
                    hold_resolve();
                }
            })),
            ..Default::default()
        },
        commands(json!(["kagari.peekReferences", "kagari.run"])),
    );
    client.open(&file, 1, ROOT);
    let measure = find_range(ROOT, "measure");
    let declaration = find_range(ROOT, "CountValue");
    let call = ROOT.rfind("measure()").unwrap();
    assert_eq!(
        client.definition(&file, at(ROOT, call)),
        Some(Location::new(file.clone(), measure))
    );
    assert!(lenses(&mut client, &file).is_empty());

    configure(
        &client,
        json!({"codeLens": {"references": true, "implementations": true, "runnables": true}}),
    );
    let offered = lenses(&mut client, &file);
    assert!(
        offered
            .iter()
            .all(|lens| lens.command.is_none() && lens.data.is_some())
    );
    let references = offered
        .iter()
        .find(|lens| lens.range == measure)
        .unwrap()
        .clone();
    let resolved = client
        .roundtrip::<CodeLensResolve>(references.clone())
        .unwrap();
    let (title, locations) = command(&resolved);
    assert_eq!(title, "4 references");
    let mut expected = vec![Location::new(
        file.clone(),
        Range::new(at(ROOT, call), at(ROOT, call + "measure".len())),
    )];
    expected.extend(DOWNSTREAM.match_indices("measure").map(|(start, name)| {
        Location::new(
            downstream.clone(),
            Range::new(at(DOWNSTREAM, start), at(DOWNSTREAM, start + name.len())),
        )
    }));
    assert_eq!(locations.len(), expected.len());
    assert!(locations.iter().all(|site| expected.contains(site)));

    let implementations = offered
        .into_iter()
        .filter(|lens| lens.range == declaration)
        .map(|lens| client.roundtrip::<CodeLensResolve>(lens).unwrap())
        .find(|lens| command(lens).0 == "1 implementation")
        .unwrap();
    let (_, sites) = command(&implementations);
    assert_eq!(sites.len(), 1);
    assert_eq!(sites[0].uri, downstream);
    assert_eq!(
        sites[0].range.start,
        find_range(DOWNSTREAM, "impl CountValue").start
    );

    let id = RequestId::from(9001);
    client.request_with_id::<CodeLensResolve>(id.clone(), references.clone());
    resolve.wait();
    configure(&client, json!({"codeLens": {"runnables": false}}));
    client.fence();
    resolve.release();
    assert_eq!(
        client.response(&id).unwrap_err().code,
        ErrorCode::ContentModified as i32
    );

    let mut tampered = references.clone();
    tampered.range.end.character += 1;
    assert!(client.roundtrip::<CodeLensResolve>(tampered).is_err());
    client.change(
        &file,
        2,
        &ROOT.replace("    measure()", "    measure() + 1"),
    );
    assert!(
        client
            .roundtrip::<CodeLensResolve>(references)
            .unwrap_err()
            .message
            .contains("current workspace")
    );

    configure(&client, json!({"codeLens": {"references": false}}));
    let offered = lenses(&mut client, &file);
    assert_eq!(offered.len(), 1);
    assert_eq!(offered[0].range, declaration);
    assert_eq!(
        command(
            &client
                .roundtrip::<CodeLensResolve>(offered[0].clone())
                .unwrap()
        )
        .0,
        "1 implementation"
    );
    client.shutdown();
}

#[test]
fn code_lens_requires_advertised_commands_and_explicit_opt_in() {
    let scratch = Scratch::new();
    let path = scratch.0.join("file with spaces & 100%.kgr");
    let file = file_uri(&path);
    fs::write(&path, MAIN).unwrap();
    for caps in [
        ClientCapabilities::default(),
        commands(json!(["unknown.run"])),
        commands(json!("kagari.run")),
        commands(json!(["kagari.run", false])),
    ] {
        let mut client =
            TestLspClient::start_with_capabilities(&scratch.0, &[], Hooks::default(), caps);
        client.open(&file, 1, MAIN);
        configure(
            &client,
            json!({"codeLens": {"references": true, "implementations": true, "runnables": true}}),
        );
        assert!(lenses(&mut client, &file).is_empty());
        client.shutdown();
    }

    for (names, expected) in [
        (json!(["kagari.run"]), vec![("Run", "kagari.run")]),
        (json!(["kagari.debug"]), vec![("Debug", "kagari.debug")]),
        (json!(["kagari.runTests"]), vec![]),
        (
            json!(["kagari.run", "kagari.debug", "kagari.runTests"]),
            vec![("Run", "kagari.run"), ("Debug", "kagari.debug")],
        ),
    ] {
        let mut client = TestLspClient::start_with_capabilities(
            &scratch.0,
            &[],
            Hooks::default(),
            commands(names),
        );
        client.open(&file, 1, MAIN);
        assert!(lenses(&mut client, &file).is_empty());
        configure(&client, json!({"codeLens": {"runnables": true}}));
        configure(&client, json!({"codeLens": {"references": true}}));
        assert_runnables(&mut client, &path, None, &expected);
        for uri in [
            "untitled:main.kgr".parse().unwrap(),
            file_uri(&scratch.0.join("main.txt")),
        ] {
            client.open(&uri, 1, MAIN);
            assert!(lenses(&mut client, &uri).is_empty());
        }
        client.shutdown();
    }
}

#[test]
fn code_lens_uses_workspace_manifest_and_only_member_roots_without_semantic_views() {
    let scratch = Scratch::new();
    let app = scratch.package("app", MAIN);
    let lib = scratch.package("lib", ROOT);
    let child = lib.join("downstream.kgr");
    fs::write(&child, MAIN).unwrap();
    let manifest = scratch.0.join("Kagari.toml");
    fs::write(&manifest, "[workspace]\nmembers = ['app', 'lib']\n").unwrap();
    let mut client = TestLspClient::start_with_capabilities(
        &scratch.0,
        &[&scratch.0],
        Hooks {
            request: Some(Arc::new(|_, views| assert!(views.is_empty()))),
            ..Default::default()
        },
        commands(json!(["kagari.run", "kagari.debug", "kagari.runTests"])),
    );
    configure(&client, json!({"codeLens": {"runnables": true}}));
    let main = app.join("root.kgr");
    client.open(&file_uri(&main), 1, MAIN);
    assert_runnables(
        &mut client,
        &main,
        Some((&manifest, "app")),
        &[("Run Tests", "kagari.runTests"), ("Run", "kagari.run")],
    );
    let library = lib.join("root.kgr");
    client.open(&file_uri(&library), 1, ROOT);
    assert_runnables(
        &mut client,
        &library,
        Some((&manifest, "lib")),
        &[("Run Tests", "kagari.runTests")],
    );
    client.open(&file_uri(&child), 1, MAIN);
    assert!(lenses(&mut client, &file_uri(&child)).is_empty());
    client.shutdown();
}

#[test]
fn code_lens_never_picks_a_shared_root_or_non_member_dependency() {
    let scratch = Scratch::new();
    let path = scratch.0.join("rules.kgr");
    fs::write(&path, MAIN).unwrap();
    let a = rules_root(&scratch, "a", MAIN);
    let b = rules_root(&scratch, "b", MAIN);
    let mut client = TestLspClient::start_with_capabilities(
        &scratch.0,
        &[&a, &b],
        Hooks::default(),
        commands(json!(["kagari.run", "kagari.debug", "kagari.runTests"])),
    );
    client.roundtrip::<RefreshDeclarations>(()).unwrap();
    configure(&client, json!({"codeLens": {"runnables": true}}));
    let file = file_uri(&path);
    client.open(&file, 1, MAIN);
    assert!(lenses(&mut client, &file).is_empty());
    let dep = file_uri(&a.join("backend/lib.kgr"));
    client.open(&dep, 1, MAIN);
    assert!(lenses(&mut client, &dep).is_empty());
    client.notify::<DidChangeWorkspaceFolders>(DidChangeWorkspaceFoldersParams {
        event: WorkspaceFoldersChangeEvent {
            added: vec![],
            removed: vec![folder(&b)],
        },
    });
    assert_runnables(
        &mut client,
        &path,
        Some((&a.join("Kagari.toml"), "a")),
        &[("Run Tests", "kagari.runTests"), ("Run", "kagari.run")],
    );
    client.shutdown();
}

#[test]
fn code_lens_refreshes_delivered_run_targets_after_graph_changes() {
    let scratch = Scratch::new();
    let root = scratch.package("app", MAIN);
    let manifest = root.join("Kagari.toml");
    let original = fs::read_to_string(&manifest).unwrap();
    fs::write(root.join("other.kgr"), MAIN).unwrap();
    let file = file_uri(&root.join("root.kgr"));

    // Hold the server's refresh request outstanding across several graph commits.
    let (client, server) = Connection::memory();
    let cwd = scratch.0.clone();
    let worker = thread::spawn(move || {
        let trace = TraceSink::open(TraceTarget::Off).unwrap();
        let mut config = ServerConfig::new(0, 1);
        config.code_lens.runnables = true;
        MainLoop::new(cwd, config, &trace)
            .unwrap()
            .run(server)
            .unwrap()
    });
    let send = |message| client.sender.send(message).unwrap();
    let notify =
        |method: &str, params: Value| send(Notification::new(method.into(), params).into());
    let acknowledge = |id| send(Response::new_ok(id, ()).into());
    let request = |method: &str, params: Value| {
        let mut refreshes = Vec::new();
        send(Request::new(1.into(), method.into(), params).into());
        loop {
            match client
                .receiver
                .recv_timeout(Duration::from_secs(15))
                .unwrap()
            {
                Message::Notification(_) => {}
                Message::Request(request) => {
                    assert_eq!(request.method, CodeLensRefresh::METHOD);
                    assert!(request.params.is_null());
                    refreshes.push(request.id);
                }
                Message::Response(response) => {
                    return (response.response_result.unwrap(), refreshes);
                }
            }
        }
    };
    request(
        "initialize",
        json!({
            "workspaceFolders": [folder(&root)],
            "capabilities": {
                "workspace": {"codeLens": {"refreshSupport": true}},
                "experimental": {"kagari": {"commands": ["kagari.run"]}}
            }
        }),
    );
    notify("initialized", json!({}));
    request(RefreshDeclarations::METHOD, Value::Null);
    notify(
        "textDocument/didOpen",
        json!({"textDocument": {
            "uri": file, "languageId": "kagari", "version": 1, "text": MAIN
        }}),
    );
    let list = || request(CodeLensRequest::METHOD, json!(lens_params(&file)));
    let (offered, refreshes) = list();
    assert!(refreshes.is_empty());
    let (resolved, _) = request(CodeLensResolve::METHOD, offered[0].clone());
    assert_eq!(resolved["command"]["arguments"][0]["package"], "app");

    let change_manifest = |text: &str| {
        fs::write(&manifest, text).unwrap();
        notify(
            "workspace/didChangeWatchedFiles",
            json!({"changes": [
                {"uri": file_uri(&manifest), "type": 2}
            ]}),
        );
        list()
    };
    let (offered, refreshes) = change_manifest(&original.replace("root.kgr", "other.kgr"));
    assert_eq!(
        refreshes.len(),
        1,
        "unchanged source lost its package target"
    );
    let (resolved, _) = request(CodeLensResolve::METHOD, offered[0].clone());
    let argument = &resolved["command"]["arguments"][0];
    assert_eq!(argument.as_object().unwrap().len(), 1);
    assert_eq!(
        Path::new(argument["file"].as_str().unwrap()),
        root.join("root.kgr")
    );

    acknowledge(refreshes[0].clone());
    let (_, restored) = change_manifest(&original);
    assert_eq!(restored.len(), 1);
    for name in ["temp", "renamed"] {
        let (_, pending) = change_manifest(&original.replace("'app'", &format!("'{name}'")));
        assert!(pending.is_empty());
    }
    acknowledge(restored[0].clone());
    let (offered, trailing) = list();
    assert_eq!(trailing.len(), 1);
    acknowledge(trailing[0].clone());
    let (resolved, _) = request(CodeLensResolve::METHOD, offered[0].clone());
    assert_eq!(resolved["command"]["arguments"][0]["package"], "renamed");
    assert!(
        request(RefreshDeclarations::METHOD, Value::Null)
            .1
            .is_empty()
    );
    notify(
        "textDocument/didChange",
        json!({
            "textDocument": {"uri": file, "version": 2},
            "contentChanges": [{"text": MAIN.replace("42", "43")}]
        }),
    );
    assert!(list().1.is_empty());
    notify(
        "workspace/didChangeWorkspaceFolders",
        json!({
            "event": {"added": [], "removed": [folder(&root)]}
        }),
    );
    let (_, removed) = list();
    assert_eq!(removed.len(), 1);
    acknowledge(removed[0].clone());
    request("shutdown", Value::Null);
    notify("exit", Value::Null);
    assert_eq!(worker.join().unwrap(), ExitCode::SUCCESS);
}

#[test]
fn code_lens_rechecks_runnable_identity_lifetime_config_and_publication() {
    let scratch = Scratch::new();
    let root = scratch.package("app", MAIN);
    let file = file_uri(&root.join("root.kgr"));
    let (resolve, hold_resolve) = Gate::new("runnable resolve before config change");
    let (list, hold_list) = Gate::new("runnable list before owner loss");
    let mut client = TestLspClient::start_with_capabilities(
        &scratch.0,
        &[&root],
        Hooks {
            request: Some(Arc::new(move |id, _| {
                if *id == RequestId::from(9001) {
                    hold_resolve();
                }
                if *id == RequestId::from(9002) {
                    hold_list();
                }
            })),
            ..Default::default()
        },
        commands(json!(["kagari.run", "kagari.runTests"])),
    );
    client.open(&file, 1, MAIN);
    configure(&client, json!({"codeLens": {"runnables": true}}));
    let run = |client: &mut TestLspClient| {
        lenses(client, &file)
            .into_iter()
            .find(|lens| lens.range == find_range(MAIN, "main"))
            .unwrap()
    };
    let old = run(&mut client);
    let mut tampered = old.clone();
    tampered.data.as_mut().unwrap()["kind"] = json!({"runnable": "runTests"});
    assert_eq!(
        client
            .roundtrip::<CodeLensResolve>(tampered)
            .unwrap_err()
            .code,
        ErrorCode::InvalidParams as i32
    );
    client.change(&file, 2, MAIN);
    assert!(client.roundtrip::<CodeLensResolve>(old).is_err());
    let old = run(&mut client);
    client.close(&file);
    client.open(&file, 2, MAIN);
    assert!(client.roundtrip::<CodeLensResolve>(old).is_err());

    let fresh = run(&mut client);
    let id = RequestId::from(9001);
    client.request_with_id::<CodeLensResolve>(id.clone(), fresh.clone());
    resolve.wait();
    configure(&client, json!({"codeLens": {"runnables": false}}));
    client.fence();
    resolve.release();
    assert_eq!(
        client.response(&id).unwrap_err().code,
        ErrorCode::ContentModified as i32
    );
    assert!(
        client
            .roundtrip::<CodeLensResolve>(fresh)
            .unwrap_err()
            .message
            .contains("disabled")
    );
    configure(&client, json!({"codeLens": {"runnables": true}}));
    let fresh = run(&mut client);
    let id = RequestId::from(9002);
    client.request_with_id::<CodeLensRequest>(id.clone(), lens_params(&file));
    list.wait();
    client.notify::<DidChangeWorkspaceFolders>(DidChangeWorkspaceFoldersParams {
        event: WorkspaceFoldersChangeEvent {
            added: vec![],
            removed: vec![folder(&root)],
        },
    });
    client.fence();
    list.release();
    assert_eq!(
        client.response(&id).unwrap_err().code,
        ErrorCode::ContentModified as i32
    );
    assert!(client.roundtrip::<CodeLensResolve>(fresh).is_err());
    client.shutdown();
}

fn assert_runnables(
    client: &mut TestLspClient,
    path: &Path,
    package: Option<(&Path, &str)>,
    expected: &[(&str, &str)],
) {
    let offered = lenses(client, &file_uri(path));
    assert_eq!(offered.len(), expected.len(), "{offered:?}");
    for (lens, &(title, name)) in offered.into_iter().zip(expected) {
        assert!(lens.command.is_none());
        assert_eq!(
            lens.range,
            if name == "kagari.runTests" {
                Range::default()
            } else {
                find_range(MAIN, "main")
            }
        );
        let command = client
            .roundtrip::<CodeLensResolve>(lens)
            .unwrap()
            .command
            .unwrap();
        assert_eq!(
            (command.title.as_str(), command.command.as_str()),
            (title, name)
        );
        let arguments = command.arguments.unwrap();
        let [arg] = arguments.as_slice() else {
            panic!("{arguments:?}")
        };
        let object = arg.as_object().unwrap();
        assert_eq!(Path::new(object["file"].as_str().unwrap()), path);
        if let Some((manifest, package)) = package {
            assert_eq!(object.len(), 3);
            assert_eq!(Path::new(object["manifest"].as_str().unwrap()), manifest);
            assert_eq!(object["package"], package);
        } else {
            assert_eq!(object.len(), 1);
        }
    }
}

fn commands(names: Value) -> ClientCapabilities {
    ClientCapabilities {
        experimental: Some(json!({"kagari": {"commands": names}})),
        ..Default::default()
    }
}

fn configure(client: &TestLspClient, settings: Value) {
    client.notify::<DidChangeConfiguration>(DidChangeConfigurationParams {
        settings: json!({"kagari": settings}),
    });
}

fn inlay(client: &mut TestLspClient, file: &Uri, viewport: Range) -> Vec<InlayHint> {
    client
        .roundtrip::<InlayHintRequest>(InlayHintParams {
            work_done_progress_params: Default::default(),
            text_document: TextDocumentIdentifier::new(file.clone()),
            range: viewport,
        })
        .unwrap()
        .unwrap_or_default()
}

fn lens_params(file: &Uri) -> CodeLensParams {
    CodeLensParams {
        text_document: TextDocumentIdentifier::new(file.clone()),
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
    }
}

fn lenses(client: &mut TestLspClient, file: &Uri) -> Vec<CodeLens> {
    client
        .roundtrip::<CodeLensRequest>(lens_params(file))
        .unwrap()
        .unwrap_or_default()
}

fn command(lens: &CodeLens) -> (&str, Vec<Location>) {
    let command = lens.command.as_ref().unwrap();
    assert_eq!(command.command, "kagari.peekReferences");
    let arguments = command.arguments.as_ref().unwrap();
    assert_eq!(arguments.len(), 3);
    assert_eq!(
        from_value::<Position>(arguments[1].clone()).unwrap(),
        lens.range.start
    );
    (&command.title, from_value(arguments[2].clone()).unwrap())
}

fn find_range(text: &str, needle: &str) -> Range {
    let start = text.find(needle).unwrap();
    Range::new(at(text, start), at(text, start + needle.len()))
}

fn at(text: &str, offset: usize) -> Position {
    let source = SourceFile::new("presentation.kgr", text);
    let position = source.position(offset, PositionEncoding::Utf16).unwrap();
    Position::new(
        position.line.try_into().unwrap(),
        position.character.try_into().unwrap(),
    )
}
