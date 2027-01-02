//! Protocol observations of Slice 1.2 context isolation and invalidation.

use super::harness::{Gate, MarkedSource, Scratch, TestLspClient, definition_at, file_uri, folder};
use super::protocol_tokens;
use crate::{
    handlers::REFRESH_DECLARATIONS, main_loop::Hooks, protocol::local_file_path, state::ContextKey,
};
use crossbeam_channel::{bounded, unbounded};
use kagari_base::identity::MAX_IDENTITY_PATH_BYTES;
use kagari_source::declaration_tree::{DEFAULT_DIRECTORY, profile};
use kagari_std_source::packaged_modules;
use lsp_server::{ErrorCode, RequestId};
use lsp_types::{
    CodeActionContext, CodeActionKind, CodeActionOrCommand, CodeActionParams, CompletionItem,
    CompletionItemKind, CompletionParams, CompletionResponse, Diagnostic, DiagnosticSeverity,
    DidChangeConfigurationParams, DidChangeWatchedFilesParams, DidChangeWorkspaceFoldersParams,
    DidCloseTextDocumentParams, DocumentFormattingParams, FileChangeType, FileEvent,
    FormattingOptions, GotoDefinitionResponse, HoverParams, Location, NumberOrString, Position,
    Range, ReferenceContext, ReferenceParams, SignatureHelpParams, TextDocumentIdentifier,
    TextDocumentPositionParams, TextEdit, Uri, WorkspaceFoldersChangeEvent,
    notification::{
        DidChangeConfiguration, DidChangeWatchedFiles, DidChangeWorkspaceFolders,
        DidCloseTextDocument,
    },
    request::{
        CodeActionRequest, Completion, Formatting, GotoDefinition, HoverRequest,
        PrepareRenameRequest, References, Request, ResolveCompletionItem, SignatureHelpRequest,
    },
};
use rstest::rstest;
use serde_json::{from_value, json};
use std::{
    fs,
    iter::from_fn,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

const CHILD: &str = include_str!("../../tests/fixtures/lsp/graph-child.kgr");
const LOOSE: &str = include_str!("../../tests/fixtures/lsp/std-loose.kgr");
const ALIAS: &str = include_str!("../../tests/fixtures/lsp/manifest-alias.kgr");
const SHARED_CONSUMER: &str = include_str!("../../tests/fixtures/lsp/shared-provider-consumer.kgr");
const SHARED_PROVIDER_V2: &str = include_str!("../../tests/fixtures/lsp/shared-provider-v2.kgr");
const LIB_BEFORE: &str = include_str!("../../tests/fixtures/lsp/context-lib-before.kgr");
const LIB_AFTER: &str = include_str!("../../tests/fixtures/lsp/context-lib-after.kgr");
const RULES: &str = include_str!("../../tests/fixtures/lsp/context-shared-rules.kgr");
const HEALTHY_BACKEND: &str =
    include_str!("../../tests/fixtures/lsp/context-rules-backend-healthy.kgr");
const MISSING_BACKEND: &str =
    include_str!("../../tests/fixtures/lsp/context-rules-backend-missing.kgr");
const SHARED_CALL: Position = Position {
    line: 1,
    character: 16,
};

#[test]
fn oversized_inline_module_returns_recovery_diagnostics_without_stranding_definitions() {
    let workspace = Scratch::new();
    let healthy = MarkedSource::new(CHILD);
    let root = workspace.package("healthy", &healthy.text);
    let healthy_file = file_uri(&root.join("root.kgr"));
    let wide = "untitled:wide.kgr".parse().unwrap();
    let parent = "x".repeat(MAX_IDENTITY_PATH_BYTES);
    let text = format!("mod {parent} {{\n    mod child {{}}\n}}\n");
    let mut client = TestLspClient::start(&workspace.0, &[&root], Hooks::default());
    client.open(&healthy_file, 1, &healthy.text);
    client.open(&wide, 2, &text);

    let range = Range::new(Position::new(1, 8), Position::new(1, 13));
    assert!(client.definition(&wide, range.start).is_none());
    let diagnostics = client.wait_diagnostics(&wide, 2).diagnostics;
    let limit = diagnostics
        .iter()
        .find(|d| d.code == Some(NumberOrString::String("E0503".into())))
        .expect("module identity recovery diagnostic");
    assert_eq!(limit.range, range);
    assert_eq!(limit.severity, Some(DiagnosticSeverity::ERROR));
    assert!(
        limit.message.contains("module identity path bytes"),
        "{limit:?}"
    );
    assert_eq!(
        client.definition(&healthy_file, healthy.caret(0)),
        Some(Location::new(
            healthy_file.clone(),
            Range::new(Position::new(0, 7), Position::new(0, 13)),
        ))
    );
    client.shutdown();
}

#[test]
fn loose_documents_follow_only_their_own_roots_std_profile() {
    let workspace = Scratch::new();
    let a = workspace.package("a", "");
    let b = workspace.package("b", "");
    let settings = profile::path(&a.join(DEFAULT_DIRECTORY));
    fs::create_dir_all(settings.parent().unwrap()).unwrap();
    fs::write(&settings, "modules = []").unwrap();
    let loose = MarkedSource::new(LOOSE);
    let pos = loose.caret(0);
    let a_loose = file_uri(&a.join("loose.kgr"));
    let b_loose = file_uri(&b.join("loose.kgr"));
    let untitled = "untitled:loose.kgr".parse().unwrap();
    let (refresh, hold_refresh) = Gate::new("root A export refresh");
    let mut client = TestLspClient::start(
        &workspace.0,
        &[&a, &b],
        Hooks {
            discovered: Some(Arc::new({
                let a = a.clone();
                move |path, id| {
                    if path == a && id == 3 {
                        hold_refresh();
                    }
                }
            })),
            ..Hooks::default()
        },
    );
    for uri in [&a_loose, &b_loose, &untitled] {
        client.open(uri, 1, &loose.text);
    }
    assert!(client.definition(&a_loose, pos).is_none());
    let target = client.definition(&b_loose, pos).unwrap();
    assert_eq!(client.definition(&untitled, pos), Some(target.clone()));

    fs::write(&settings, "modules = ['json']").unwrap();
    file_changed(&client, file_uri(&settings));
    refresh.wait();
    assert_eq!(client.definition(&b_loose, pos), Some(target.clone()));
    refresh.release();
    assert_eq!(client.definition(&a_loose, pos), Some(target.clone()));

    fs::write(&settings, "modules = []").unwrap();
    file_changed(&client, file_uri(&settings));
    assert!(client.definition(&a_loose, pos).is_none());
    client.notify::<DidChangeWorkspaceFolders>(DidChangeWorkspaceFoldersParams {
        event: WorkspaceFoldersChangeEvent {
            added: vec![],
            removed: vec![folder(&a)],
        },
    });
    assert_eq!(client.definition(&b_loose, pos), Some(target.clone()));
    assert_eq!(client.definition(&a_loose, pos), Some(target));
    client.shutdown();
}

#[test]
fn manifest_only_alias_edit_replaces_resolution_and_diagnostics_at_the_same_document_version() {
    let workspace = Scratch::new();
    let provider = workspace.package("provider", &MarkedSource::new(CHILD).text);
    let source = MarkedSource::new(ALIAS);
    let app = workspace.package("app", &source.text);
    let manifest = app.join("Kagari.toml");
    let base = fs::read_to_string(&manifest).unwrap();
    let manifest_with = |alias| {
        format!(
            "{base}[dependencies]\n{alias} = {{ package = 'provider', path = '../provider' }}\n"
        )
    };
    fs::write(&manifest, manifest_with("old_api")).unwrap();

    let target = Location::new(
        file_uri(&provider.join("root.kgr")),
        Range::new(Position::new(0, 7), Position::new(0, 13)),
    );
    let document = file_uri(&app.join("root.kgr"));
    let discoveries = Arc::new(AtomicUsize::new(0));
    let mut client = TestLspClient::start(
        &workspace.0,
        &[&app],
        Hooks {
            clear_window: Some(Duration::from_secs(60)),
            discover: Some(Arc::new({
                let discoveries = discoveries.clone();
                move |_, _| {
                    discoveries.fetch_add(1, Ordering::Relaxed);
                    Ok(())
                }
            })),
            ..Hooks::default()
        },
    );
    client.open(&document, 1, &source.text);
    assert_eq!(
        client.definition(&document, source.caret(0)),
        Some(target.clone())
    );
    assert!(client.definition(&document, source.caret(1)).is_none());
    let before = client.wait_diagnostics(&document, 1);

    fs::write(&manifest, manifest_with("new_api")).unwrap();
    let count = discoveries.load(Ordering::Relaxed);
    let edited = source.text.replacen("answer()", "answer() // body edit", 1);
    client.change(&document, 2, &edited);
    assert_eq!(
        client.definition(&document, source.caret(0)),
        Some(target.clone())
    );
    assert!(client.definition(&document, source.caret(1)).is_none());
    let still_committed = client.wait_diagnostics(&document, 2);
    assert_eq!(
        client.wait_publication(|p| p.uri == document && p.version == Some(2)),
        still_committed
    );
    assert_eq!(still_committed.diagnostics, before.diagnostics);
    assert_eq!(discoveries.load(Ordering::Relaxed), count);

    file_changed(&client, file_uri(&manifest));
    assert!(client.definition(&document, source.caret(0)).is_none());
    assert_eq!(
        client.definition(&document, source.caret(1)),
        Some(target.clone())
    );
    let after = client.wait_diagnostics(&document, 2);

    for (publication, name, line) in [(&before, "new_api", 5), (&after, "old_api", 1)] {
        assert_eq!(publication.diagnostics.len(), 1, "{publication:?}");
        let diagnostic = &publication.diagnostics[0];
        assert_eq!(
            diagnostic.code,
            Some(NumberOrString::String("E0101".into()))
        );
        assert_eq!(
            diagnostic.range,
            Range::new(Position::new(line, 4), Position::new(line, 19))
        );
        assert!(diagnostic.message.contains(name), "{diagnostic:?}");
    }
    fs::write(&manifest, manifest_with("old_api")).unwrap();
    client.save(&document);
    assert_eq!(client.definition(&document, source.caret(0)), Some(target));
    assert!(client.definition(&document, source.caret(1)).is_none());
    let restored = client.wait_diagnostics(&document, 2);
    assert_eq!(restored.diagnostics, before.diagnostics);
    let transcript = client.shutdown();
    let publications: Vec<_> = transcript
        .iter()
        .filter(|p| p.uri == document && !p.diagnostics.is_empty())
        .collect();
    assert_eq!(publications, [&before, &still_committed, &after, &restored]);
    assert!(
        transcript
            .iter()
            .any(|p| { p.uri == document && p.version == Some(2) && p.diagnostics.is_empty() })
    );
}

#[test]
fn stale_shared_provider_discovery_retries_without_rolling_back_a_sibling() {
    let workspace = Scratch::new();
    let original = MarkedSource::new(CHILD);
    let provider = workspace.package("provider", &original.text);
    let provider_path = provider.join("root.kgr");
    let provider_file = file_uri(&provider_path);
    let v1 = Location::new(
        provider_file.clone(),
        Range::new(Position::new(0, 7), Position::new(0, 13)),
    );
    let v2 = Location::new(
        provider_file,
        Range::new(Position::new(1, 7), Position::new(1, 13)),
    );
    let a = provider_consumer(&workspace, "a");
    let b = provider_consumer(&workspace, "b");
    let a_file = file_uri(&a.join("root.kgr"));
    let b_file = file_uri(&b.join("root.kgr"));
    // Per root: #1 is initialization and #2 is didOpen.
    let (stale, hold_stale) = Gate::new("root B successful discovery of provider v1 (#2)");
    let (retry, hold_retry) = Gate::new("root B retry before reading provider v2 (#3)");
    let mut client = TestLspClient::start(
        &workspace.0,
        &[&a, &b],
        Hooks {
            discovered: Some(Arc::new({
                let b = b.clone();
                move |path, id| {
                    if path == b && id == 2 {
                        hold_stale();
                    }
                }
            })),
            discover: Some(Arc::new({
                let b = b.clone();
                move |path, id| {
                    if path == b && id == 3 {
                        hold_retry();
                    }
                    Ok(())
                }
            })),
            ..Hooks::default()
        },
    );
    client.open(&a_file, 1, SHARED_CONSUMER);
    assert_eq!(client.definition(&a_file, SHARED_CALL), Some(v1.clone()));
    client.open(&b_file, 1, SHARED_CONSUMER);
    stale.wait();

    fs::write(&provider_path, SHARED_PROVIDER_V2).unwrap();
    file_changed(&client, file_uri(&a.join("Kagari.toml")));
    assert_eq!(client.definition(&a_file, SHARED_CALL), Some(v2.clone()));

    stale.release();
    // B's next scan has started, so the stale delta was processed, but the
    // retry cannot yet repair any accidental rollback of the shared base.
    retry.wait();
    assert_eq!(client.definition(&a_file, SHARED_CALL), Some(v2.clone()));
    retry.release();
    assert_eq!(client.definition(&b_file, SHARED_CALL), Some(v2));

    // A committed consumer also follows a shared base observed by another root.
    fs::write(&provider_path, &original.text).unwrap();
    file_changed(&client, file_uri(&a.join("Kagari.toml")));
    assert_eq!(client.definition(&a_file, SHARED_CALL), Some(v1.clone()));
    assert_eq!(client.definition(&b_file, SHARED_CALL), Some(v1));
    client.shutdown();
}

#[test]
fn queued_shared_definition_rejects_a_new_epoch_of_an_already_committed_root() {
    let workspace = Scratch::new();
    let source = MarkedSource::new(CHILD);
    let provider = workspace.package("provider", &source.text);
    let provider_file = file_uri(&provider.join("root.kgr"));
    let target = Location::new(
        provider_file.clone(),
        Range::new(Position::new(0, 7), Position::new(0, 13)),
    );
    let a = provider_consumer(&workspace, "a");
    let b = provider_consumer(&workspace, "b");
    let (refresh, hold_refresh) = Gate::new("root A manifest discovery (#3)");
    let mut client = TestLspClient::start(
        &workspace.0,
        &[&a, &b],
        Hooks {
            discover: Some(Arc::new({
                let a = a.clone();
                move |path, id| {
                    if path == a && id == 3 {
                        hold_refresh();
                    }
                    Ok(())
                }
            })),
            ..Hooks::default()
        },
    );
    for root in [&a, &b] {
        let document = file_uri(&root.join("root.kgr"));
        client.open(&document, 1, SHARED_CONSUMER);
        assert_eq!(
            client.definition(&document, SHARED_CALL),
            Some(target.clone())
        );
    }

    file_changed(&client, file_uri(&a.join("Kagari.toml")));
    refresh.wait();
    let params = definition_at(&provider_file, source.caret(0));
    let queued = client.request::<GotoDefinition>(params);
    client.fence(); // Admit while A is in flight and B is still committed.
    file_changed(&client, file_uri(&b.join("Kagari.toml")));
    assert_eq!(
        client.response(&queued).unwrap_err().code,
        ErrorCode::ContentModified as i32
    );

    refresh.release();
    assert_eq!(
        client.definition(&provider_file, source.caret(0)),
        Some(target)
    );
    client.shutdown();
}

#[test]
fn shared_provider_formatting_requires_effective_options_to_agree() {
    let workspace = Scratch::new();
    let source = MarkedSource::new(CHILD);
    let provider = workspace.package("provider", &source.text);
    let provider_file = file_uri(&provider.join("root.kgr"));
    let target = Location::new(
        provider_file.clone(),
        Range::new(Position::new(0, 7), Position::new(0, 13)),
    );
    let a = provider_consumer(&workspace, "a");
    let b = provider_consumer(&workspace, "b");
    for (root, width) in [(&a, 30), (&b, 70)] {
        fs::write(
            root.join("Kagari.tools.toml"),
            format!("[format]\nmax_width = {width}\n"),
        )
        .unwrap();
    }
    let mut client = TestLspClient::start(&workspace.0, &[&a, &b], Hooks::default());
    // Fence both graphs before opening a dependency outside the workspace roots.
    for root in [&a, &b] {
        let document = file_uri(&root.join("root.kgr"));
        client.open(&document, 1, SHARED_CONSUMER);
        assert_eq!(
            client.definition(&document, SHARED_CALL),
            Some(target.clone())
        );
    }
    let edited = source.text.replacen("    42", " 42", 1);
    client.open(&provider_file, 1, &edited);
    assert_eq!(
        client.definition(&provider_file, source.caret(0)),
        Some(target)
    );

    let params = DocumentFormattingParams {
        text_document: TextDocumentIdentifier::new(provider_file),
        options: FormattingOptions {
            tab_size: 4,
            insert_spaces: true,
            ..Default::default()
        },
        work_done_progress_params: Default::default(),
    };
    let error = client.roundtrip::<Formatting>(params.clone()).unwrap_err();
    assert_eq!(error.code, ErrorCode::RequestFailed as i32);
    assert!(error.message.contains("roots disagree"), "{error:?}");

    client.notify::<DidChangeConfiguration>(DidChangeConfigurationParams {
        settings: json!({"kagari": {"format": {"maxWidth": 100}}}),
    });
    assert_eq!(
        client.roundtrip::<Formatting>(params).unwrap(),
        Some(vec![TextEdit::new(
            Range::new(Position::new(1, 1), Position::new(1, 1)),
            "   ".into(),
        )])
    );
    client.shutdown();
}

fn signature_at(uri: &Uri, position: Position) -> SignatureHelpParams {
    SignatureHelpParams {
        text_document_position_params: TextDocumentPositionParams::new(
            TextDocumentIdentifier::new(uri.clone()),
            position,
        ),
        work_done_progress_params: Default::default(),
        context: None,
    }
}

#[test]
fn library_signature_edit_rechecks_app_and_retains_independent_tool_view() {
    let workspace = Scratch::new();
    let app = workspace.package("app", SHARED_CONSUMER);
    let lib = workspace.package("lib", LIB_BEFORE);
    fs::write(
        app.join("Kagari.toml"),
        "[package]\nname = 'app'\nversion = '1.0.0'\nroot = 'root.kgr'\n\
         [dependencies]\npublic_api = { package = 'lib', path = '../lib' }\n",
    )
    .unwrap();
    let tool_source = MarkedSource::new(CHILD);
    let tool = workspace.package("tool", &tool_source.text);
    fs::write(
        workspace.0.join("Kagari.toml"),
        "[workspace]\nmembers = ['app', 'lib', 'tool']\n",
    )
    .unwrap();
    let app_path = app.join("root.kgr");
    let app_file = file_uri(&app_path);
    let lib_file = file_uri(&lib.join("root.kgr"));
    let tool_file = file_uri(&tool.join("root.kgr"));
    let tool_target = Location::new(
        tool_file.clone(),
        Range::new(Position::new(0, 7), Position::new(0, 13)),
    );
    let lib_target = |line| {
        Location::new(
            lib_file.clone(),
            Range::new(Position::new(line, 7), Position::new(line, 13)),
        )
    };
    let (observed, views) = bounded(4);
    let stale = RequestId::from("signature-before-library-edit".to_owned());
    let held = stale.clone();
    let (started, hold) = Gate::new("admitted app signature help");
    let mut client = TestLspClient::start(
        &workspace.0,
        &[&workspace.0],
        Hooks {
            request: Some(Arc::new(move |id, views| {
                if *id == held {
                    hold();
                } else {
                    observed.try_send((id.clone(), views.to_vec())).unwrap();
                }
            })),
            ..Hooks::default()
        },
    );
    let probe = |client: &mut TestLspClient, id: &str, uri, position, expected| {
        let id = RequestId::from(id.to_owned());
        client.request_with_id::<GotoDefinition>(id.clone(), definition_at(uri, position));
        let definition =
            from_value::<GotoDefinitionResponse>(client.response(&id).unwrap()).unwrap();
        assert_eq!(definition, GotoDefinitionResponse::Scalar(expected));
        let (observed_id, views) = views.try_recv().expect("request view observation");
        assert_eq!(observed_id, id);
        let [view] = views.try_into().expect("one owning project view");
        view
    };

    client.open(&lib_file, 1, LIB_BEFORE);
    client.open(&app_file, 1, SHARED_CONSUMER);
    let app_before = probe(
        &mut client,
        "app-before",
        &app_file,
        SHARED_CALL,
        lib_target(0),
    );
    let tool_before = probe(
        &mut client,
        "tool-before",
        &tool_file,
        tool_source.caret(0),
        tool_target.clone(),
    );
    let app_id = app_before
        .physical_sources()
        .files()
        .find(|file| Path::new(file.name()) == app_path)
        .expect("app source in its original view")
        .id();
    assert!(
        app_before
            .check_program(app_id, &Default::default())
            .is_ok()
    );

    let request = signature_at(&app_file, Position::new(1, 23));
    let signature = |client: &mut TestLspClient, expected_view: &Arc<_>| {
        let help = client
            .roundtrip::<SignatureHelpRequest>(request.clone())
            .unwrap()
            .unwrap();
        let (_, captured) = views.try_recv().unwrap();
        assert!(matches!(captured.as_slice(), [view] if Arc::ptr_eq(view, expected_view)));
        help.signatures[0].label.clone()
    };
    assert_eq!(signature(&mut client, &app_before), "fn answer() -> i32");
    client.request_with_id::<SignatureHelpRequest>(stale.clone(), request.clone());
    started.wait();
    client.change(&lib_file, 2, LIB_AFTER);
    client.fence();
    started.release();
    assert_eq!(
        client.response(&stale).unwrap_err().code,
        ErrorCode::ContentModified as i32
    );
    let app_after = probe(
        &mut client,
        "app-after",
        &app_file,
        SHARED_CALL,
        lib_target(1),
    );
    let tool_after = probe(
        &mut client,
        "tool-after",
        &tool_file,
        tool_source.caret(0),
        tool_target,
    );
    assert_eq!(signature(&mut client, &app_after), "fn answer() -> bool");
    assert!(!Arc::ptr_eq(&app_before, &app_after));
    assert!(Arc::ptr_eq(&tool_before, &tool_after));
    let publication = client.wait_diagnostics(&app_file, 1);
    let [error] = publication.diagnostics.as_slice() else {
        panic!("expected the return type error in the untouched app: {publication:?}");
    };
    assert_eq!(error.code, Some(NumberOrString::String("E0229".into())));
    assert_eq!(error.severity, Some(DiagnosticSeverity::ERROR));
    assert_eq!(
        error.range,
        Range::new(Position::new(1, 4), Position::new(1, 24))
    );
    client.shutdown();
}

#[test]
fn signature_help_requires_the_same_physical_declaration_across_owners() {
    let workspace = Scratch::new();
    let source = SHARED_CONSUMER.replace("public_api", "backend");
    let path = workspace.0.join("rules.kgr");
    fs::write(&path, &source).unwrap();
    let file = file_uri(&path);
    let a = rules_root(&workspace, "a", LIB_BEFORE);
    let b = rules_root(&workspace, "b", LIB_BEFORE);
    let mut client = TestLspClient::start(&workspace.0, &[&a, &b], Hooks::default());
    client.roundtrip::<RefreshDeclarations>(()).unwrap();
    client.open(&file, 1, &source);
    let request = signature_at(&file, Position::new(1, 20));
    assert!(
        client
            .roundtrip::<SignatureHelpRequest>(request.clone())
            .unwrap()
            .is_none()
    );
    client.notify::<DidChangeWorkspaceFolders>(DidChangeWorkspaceFoldersParams {
        event: WorkspaceFoldersChangeEvent {
            added: Vec::new(),
            removed: vec![folder(&b)],
        },
    });
    let help = client
        .roundtrip::<SignatureHelpRequest>(request)
        .unwrap()
        .unwrap();
    assert_eq!(help.signatures[0].label, "fn answer() -> i32");
    client.shutdown();
}

fn completion_items(
    client: &mut TestLspClient,
    file: &Uri,
    position: Position,
) -> Vec<CompletionItem> {
    let result = client
        .roundtrip::<Completion>(CompletionParams {
            text_document_position: TextDocumentPositionParams::new(
                TextDocumentIdentifier::new(file.clone()),
                position,
            ),
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
            context: None,
        })
        .unwrap();
    let Some(CompletionResponse::List(result)) = result else {
        panic!("{result:?}");
    };
    result.items
}

const POSTFIX_SHARED: &str = include_str!("../../tests/fixtures/lsp/postfix-wire-shared.kgr");

fn postfix_owners(
    workspace: &Scratch,
    source: &str,
    backend: &str,
) -> (TestLspClient, Uri, PathBuf) {
    let path = workspace.0.join("rules.kgr");
    fs::write(&path, source).unwrap();
    let file = file_uri(&path);
    // Byte-identical backends provide distinct physical declarations.
    let a = rules_root(workspace, "a", backend);
    let b = rules_root(workspace, "b", backend);
    let caps = from_value(
        json!({"textDocument":{"completion":{"completionItem":{"snippetSupport":true}}}}),
    )
    .unwrap();
    let mut client =
        TestLspClient::start_with_capabilities(&workspace.0, &[&a, &b], Hooks::default(), caps);
    client.roundtrip::<RefreshDeclarations>(()).unwrap();
    (client, file, b)
}

#[rstest]
#[case::terminated(";")]
#[case::before_call("\n    check(1);")]
fn postfix_wire_requires_agreement_on_the_inner_call_not_just_its_type(#[case] after: &str) {
    let workspace = Scratch::new();
    let source = POSTFIX_SHARED.replace(".ifx();", &format!(".ifx(){after}"));
    // `check` is the same parameter in both views. Only the inner call differs.
    let (mut client, file, b) = postfix_owners(&workspace, &source, LIB_BEFORE);
    let disputed = MarkedSource::new(&source.replace(".ifx()", ".if$0"));
    client.open(&file, 1, &disputed.text);
    let menu = completion_items(&mut client, &file, disputed.caret(0));
    assert!(
        menu.iter()
            .any(|i| i.label == "ifx" && i.kind == Some(CompletionItemKind::METHOD))
    );
    assert!(!menu.iter().any(|i| i.label == "if"));

    let shared = MarkedSource::new(&source.replace("source()).ifx()", "42).if$0"));
    client.change(&file, 2, &shared.text);
    let agreed = completion_items(&mut client, &file, shared.caret(0))
        .into_iter()
        .find(|i| i.label == "if" && i.kind == Some(CompletionItemKind::SNIPPET))
        .expect("both owners call the same check(42)");
    client
        .roundtrip::<ResolveCompletionItem>(agreed.clone())
        .unwrap();
    client.notify::<DidChangeWorkspaceFolders>(DidChangeWorkspaceFoldersParams {
        event: WorkspaceFoldersChangeEvent {
            added: Vec::new(),
            removed: vec![folder(&b)],
        },
    });
    let stale = client
        .roundtrip::<ResolveCompletionItem>(agreed)
        .unwrap_err();
    assert_eq!(stale.code, ErrorCode::RequestFailed as i32);
    assert!(stale.message.contains("identity"), "{stale:?}");
    client.change(&file, 3, &disputed.text);
    let menu = completion_items(&mut client, &file, disputed.caret(0));
    assert!(
        menu.iter()
            .any(|i| i.label == "if" && i.kind == Some(CompletionItemKind::SNIPPET)),
        "one owner can prove check(source())"
    );
    client.shutdown();
}

#[rstest]
#[case::negate("not", "bool", "ifx")]
#[case::initializer("not", "bool", "not")]
#[case::immutable("val", "bool", "ifx")]
#[case::mutable("var", "bool", "ifx")]
#[case::exit("return", "bool", "ifx")]
#[case::iteration("for", "[i32]", "len")]
#[case::enum_match("match", "Option<i32>", "is_some")]
fn postfix_wire_disagreement_filters_only_the_rewrite(
    #[case] keyword: &str,
    #[case] result: &str,
    #[case] member: &str,
) {
    let workspace = Scratch::new();
    let signature = if keyword == "return" {
        "-> bool) -> bool {".to_owned()
    } else {
        format!("-> {result}) {{")
    };
    let text = POSTFIX_SHARED
        .replace("-> bool) {", &signature)
        .replace(".ifx();", &format!(".{keyword}$0;"));
    let text = if member == "not" {
        text.replace("check(source())", "val disabled = check(source())")
    } else {
        text
    };
    let disputed = MarkedSource::new(&text);
    let shared = MarkedSource::new(&text.replace("source()", "42"));
    let (mut client, file, b) = postfix_owners(&workspace, &disputed.text, LIB_BEFORE);
    let check = |client: &mut TestLspClient, source: &MarkedSource, expected| {
        let menu = completion_items(client, &file, source.caret(0));
        assert!(
            menu.iter()
                .any(|i| i.label == member && i.kind == Some(CompletionItemKind::METHOD)),
            "{member} on {}",
            source.text
        );
        let offered = menu.iter().any(|i| {
            i.kind == Some(CompletionItemKind::SNIPPET) && i.filter_text.as_deref() == Some(keyword)
        });
        assert_eq!(offered, expected, "{}", source.text);
    };
    client.open(&file, 1, &disputed.text);
    check(&mut client, &disputed, false);
    client.change(&file, 2, &shared.text);
    check(&mut client, &shared, true);
    client.notify::<DidChangeWorkspaceFolders>(DidChangeWorkspaceFoldersParams {
        event: WorkspaceFoldersChangeEvent {
            added: Vec::new(),
            removed: vec![folder(&b)],
        },
    });
    client.change(&file, 3, &disputed.text);
    check(&mut client, &disputed, true);
    client.shutdown();
}

#[test]
fn postfix_wire_match_requires_one_physical_enum_even_when_all_arm_spellings_agree() {
    let workspace = Scratch::new();
    let source = include_str!("../../tests/fixtures/lsp/postfix-wire-match-shared.kgr");
    let backend = include_str!("../../tests/fixtures/lsp/protocol-match-choices.kgr");
    let (mut client, file, b) = postfix_owners(&workspace, source, backend);
    let draft = MarkedSource::new(&source.replace(".matches()", ".match$0"));
    client.open(&file, 1, &draft.text);
    let menu = completion_items(&mut client, &file, draft.caret(0));
    assert!(!menu.iter().any(|i| i.label == "match"));
    let method = menu
        .iter()
        .find(|i| i.label == "matches" && i.kind == Some(CompletionItemKind::METHOD))
        .expect("shared method survives enum disagreement");
    assert!(method.additional_text_edits.is_none());
    client
        .roundtrip::<ResolveCompletionItem>(method.clone())
        .unwrap();

    client.notify::<DidChangeWorkspaceFolders>(DidChangeWorkspaceFoldersParams {
        event: WorkspaceFoldersChangeEvent {
            added: Vec::new(),
            removed: vec![folder(&b)],
        },
    });
    let menu = completion_items(&mut client, &file, draft.caret(0));
    assert!(
        menu.iter()
            .any(|i| i.label == "match" && i.kind == Some(CompletionItemKind::SNIPPET))
    );
    client.shutdown();
}

#[test]
fn postfix_wire_match_loses_only_the_arm_plan_when_one_owner_shadows_todo() {
    let workspace = Scratch::new();
    let source = MarkedSource::new("use backend::*;\nfn run(value: Option<i32>) { value.$0; }");
    let (mut client, file, b) = postfix_owners(&workspace, &source.text, LIB_BEFORE);
    let provider = file_uri(&b.join("backend/lib.kgr"));
    client.open(&file, 1, &source.text);
    let menu = |client: &mut TestLspClient| completion_items(client, &file, source.caret(0));
    let before = menu(&mut client);
    let has_match = |items: &[CompletionItem]| {
        items.iter().any(|item| {
            item.kind == Some(CompletionItemKind::SNIPPET)
                && item.filter_text.as_deref() == Some("match")
        })
    };
    assert!(has_match(&before));

    // Only B now needs core::panic::todo(). The operand, its type, and the
    // fresh names for both binding edits still agree across the two owners.
    client.open(&provider, 1, &LIB_BEFORE.replace("answer", "todo"));
    let disputed = menu(&mut client);
    assert!(!has_match(&disputed));
    for (label, kind) in [
        ("val", CompletionItemKind::SNIPPET),
        ("var", CompletionItemKind::SNIPPET),
        ("is_some", CompletionItemKind::METHOD),
    ] {
        let same_item = |item: &&CompletionItem| item.label == label && item.kind == Some(kind);
        let original = before.iter().find(same_item).unwrap();
        let retained = disputed.iter().find(same_item).unwrap();
        assert_eq!(retained.text_edit, original.text_edit);
        assert_eq!(
            retained.additional_text_edits,
            original.additional_text_edits
        );
    }
    client.close(&provider);
    assert!(has_match(&menu(&mut client)));
    client.shutdown();
}

#[test]
fn postfix_wire_for_requires_one_concrete_iteration_even_with_identical_item_types() {
    let workspace = Scratch::new();
    let backend = include_str!("../../tests/fixtures/lsp/postfix-wire-iterable.kgr");
    // Unlike the call-target cases the operand is just a shared parameter.
    // Both providers yield i32 but select different Rows, iter and next declarations.
    let source = MarkedSource::new("fn run(rows: backend::Rows) { rows.for$0; }");
    let (mut client, file, b) = postfix_owners(&workspace, &source.text, backend);
    client.open(&file, 1, &source.text);
    let offers_loop = |client: &mut TestLspClient| {
        completion_items(client, &file, source.caret(0))
            .iter()
            .any(|item| {
                item.kind == Some(CompletionItemKind::SNIPPET)
                    && item.filter_text.as_deref() == Some("for")
            })
    };
    assert!(!offers_loop(&mut client));
    client.notify::<DidChangeWorkspaceFolders>(DidChangeWorkspaceFoldersParams {
        event: WorkspaceFoldersChangeEvent {
            added: Vec::new(),
            removed: vec![folder(&b)],
        },
    });
    assert!(offers_loop(&mut client));
    client.shutdown();
}

#[test]
fn shared_source_diagnostics_survive_a_healthy_context_in_either_arrival_order() {
    let error_first = shared_rules_publication(true);
    let healthy_first = shared_rules_publication(false);
    assert_eq!(error_first, healthy_first);
}

fn shared_rules_publication(error_first: bool) -> Vec<Diagnostic> {
    const RULES_VERSION: i32 = 1;
    const WITNESS_VERSION: i32 = 2;
    const ERROR: &str = "rules-error";
    const HEALTHY: &str = "rules-healthy";

    let workspace = Scratch::new();
    let rules_path = workspace.0.join("rules.kgr");
    let witness_path = workspace.0.join("witness.kgr");
    let witness = MarkedSource::new(CHILD);
    fs::write(&rules_path, RULES).unwrap();
    fs::write(&witness_path, &witness.text).unwrap();
    let rules_file = file_uri(&rules_path);
    let witness_file = file_uri(&witness_path);
    let a = rules_root(&workspace, ERROR, MISSING_BACKEND);
    let b = rules_root(&workspace, HEALTHY, HEALTHY_BACKEND);
    let (first, second, late_path) = if error_first {
        (ERROR, HEALTHY, &b)
    } else {
        (HEALTHY, ERROR, &a)
    };
    let roots: [&Path; 2] = if error_first { [&a, &b] } else { [&b, &a] };
    let (discovery, hold_discovery) = Gate::new("second rules context discovery after didOpen");
    let (observed, updates) = unbounded();
    let mut client = TestLspClient::start_with_capabilities(
        &workspace.0,
        &roots,
        Hooks {
            clear_window: Some(Duration::from_secs(60)),
            discovered: Some(Arc::new({
                let late_path = late_path.clone();
                move |path, id| {
                    // #1 initialization, #2 refresh, #3 witness open, #4 rules open.
                    if path == late_path && id == 4 {
                        hold_discovery();
                    }
                }
            })),
            publish_diagnostics: Some(Arc::new(move |update| {
                if let ContextKey::Package(_, selection) = &update.context {
                    observed
                        .send((
                            (update.run, update.file),
                            selection.family.name().to_owned(),
                            update.client_version().unwrap(),
                            update.items.clone(),
                        ))
                        .unwrap();
                }
            })),
            ..Hooks::default()
        },
        from_value(json!({"workspace":{"workspaceEdit":{"documentChanges":true}}})).unwrap(),
    );
    // Commit both graphs before opening files outside the two root directories.
    client.roundtrip::<RefreshDeclarations>(()).unwrap();
    client.open(&witness_file, WITNESS_VERSION, &witness.text);
    client.open(&rules_file, RULES_VERSION, RULES);
    discovery.wait();

    let mut seen = from_fn(|| {
        Some(
            updates
                .recv_timeout(Duration::from_secs(15))
                .expect("rules diagnostic update"),
        )
    });
    let mut next_rules = || {
        seen.find(|(_, _, version, _)| *version == RULES_VERSION)
            .unwrap()
    };
    let (stamp, first_context, _, first_items) = next_rules();
    assert_eq!(first_context, first);
    discovery.release();
    let (second_stamp, second_context, _, second_items) = next_rules();
    assert_eq!(second_context, second);
    assert_eq!(
        second_stamp, stamp,
        "both contexts check the same file in one run"
    );
    let (errors, healthy) = if error_first {
        (first_items, second_items)
    } else {
        (second_items, first_items)
    };
    assert!(healthy.is_empty(), "healthy rules context: {healthy:?}");
    let [error] = errors.as_slice() else {
        panic!("expected the unresolved backend declaration: {errors:?}");
    };
    assert_eq!(error.code, Some(NumberOrString::String("E0101".into())));
    assert_eq!(error.severity, Some(DiagnosticSeverity::ERROR));
    assert_eq!(
        error.range,
        Range::new(Position::new(3, 4), Position::new(3, 19))
    );
    assert!(error.message.contains("verify"), "{error:?}");

    // Physical IDs are assigned by path on initial discovery, so Lane 2 emits
    // rules.kgr before witness.kgr. By this hook the second rules update is queued;
    // the semantic reply then fences it on the shared main-loop event channel.
    seen.find(|((run, _), context, version, _)| {
        *run == stamp.0 && context == second && *version == WITNESS_VERSION
    })
    .unwrap();
    assert_eq!(
        client.definition(&rules_file, Position::new(7, 14)),
        Some(Location::new(
            witness_file,
            Range::new(Position::new(0, 7), Position::new(0, 13))
        ))
    );
    // Same bytes, new version. Both owners are known and their answers
    // arrive in root order. A healthy first result must not clear the error.
    client.change(&rules_file, 3, RULES);
    let next = client.wait_publication(|p| p.uri == rules_file && p.version == Some(3));
    assert_eq!(next.diagnostics, errors);
    for owner in [first, second] {
        let (_, context, _, _) = seen.find(|(_, _, version, _)| *version == 3).unwrap();
        assert_eq!(context, owner);
    }

    // An actual overlay edit that repairs both contexts releases the clear
    // without waiting for the intentionally long test deadline.
    client.change(&rules_file, 4, &RULES.replace("backend::verify();", ""));
    let clean = client.wait_publication(|p| p.uri == rules_file && p.version == Some(4));
    assert!(clean.diagnostics.is_empty(), "{clean:?}");
    let verified: Vec<_> = updates
        .try_iter()
        .filter(|(_, _, version, _)| *version == 4)
        .collect();
    assert_eq!(verified.len(), 2, "{verified:?}");
    assert!(verified.iter().all(|(_, _, _, items)| items.is_empty()));

    // Starting from clean, a healthy owner may again finish first. There
    // is no old error to clear while the second owner is still checking.
    client.change(&rules_file, 5, RULES);
    let broken = client.wait_publication(|p| p.uri == rules_file && p.version == Some(5));
    assert_eq!(broken.diagnostics, errors);
    if error_first {
        check_disagreement(&mut client, &rules_file, &a, &b);
    }
    let transcript = client.shutdown();
    assert_eq!(
        transcript
            .iter()
            .filter(|p| p.uri == rules_file && p.version == Some(3))
            .count(),
        1
    );
    let publication = transcript
        .into_iter()
        .rfind(|publication| {
            publication.uri == rules_file && publication.version == Some(RULES_VERSION)
        })
        .expect("shared rules publication");
    assert_eq!(publication.version, Some(RULES_VERSION));
    assert_eq!(publication.diagnostics, errors);
    publication.diagnostics
}

fn check_disagreement(client: &mut TestLspClient, file: &Uri, numeric: &Path, strings: &Path) {
    // Only the numeric backend needs the quotation marks removed. The shared
    // document must still explain the error when no edit can be agreed upon.
    let text = RULES.replace("verify()", "accept(\"😀\", \"42\")");
    let actions = |client: &mut TestLspClient, version| {
        client.change(file, version, &text);
        let publication = client.wait_diagnostics(file, version);
        let [item] = publication.diagnostics.as_slice() else {
            panic!("one numeric argument mismatch: {publication:?}");
        };
        assert_eq!(item.code, Some(NumberOrString::String("E0204".into())));
        assert_eq!(
            item.range,
            Range::new(Position::new(3, 26), Position::new(3, 30))
        );
        assert!(item.message.contains("expected `i32`, found"), "{item:?}");
        assert!(
            item.message.contains("help: pass an integer literal"),
            "{item:?}"
        );
        let Some([related]) = item.related_information.as_deref() else {
            panic!("one parameter declaration: {item:?}");
        };
        assert_eq!(
            related.location,
            Location::new(
                file_uri(&numeric.join("backend/lib.kgr")),
                Range::new(Position::new(0, 29), Position::new(0, 41)),
            )
        );
        assert_eq!(related.message, "parameter `_amount` expects `i32`");
        client
            .roundtrip::<CodeActionRequest>(CodeActionParams {
                text_document: TextDocumentIdentifier::new(file.clone()),
                range: item.range,
                context: CodeActionContext {
                    diagnostics: publication.diagnostics,
                    only: Some(vec![CodeActionKind::QUICKFIX]),
                    trigger_kind: None,
                },
                work_done_progress_params: Default::default(),
                partial_result_params: Default::default(),
            })
            .unwrap()
            .unwrap_or_default()
    };
    let disputed = actions(client, 6);
    assert!(disputed.is_empty(), "{disputed:?}");
    let completes = |client: &mut TestLspClient, position, label: &str| {
        completion_items(client, file, position)
            .iter()
            .any(|item| item.label == label)
    };
    assert!(!completes(client, Position::new(3, 17), "accept"));
    assert!(completes(client, Position::new(7, 18), "answer"));
    client.notify::<DidChangeWorkspaceFolders>(DidChangeWorkspaceFoldersParams {
        event: WorkspaceFoldersChangeEvent {
            added: Vec::new(),
            removed: vec![folder(strings)],
        },
    });
    let agreed = actions(client, 7);
    assert!(completes(client, Position::new(3, 17), "accept"));
    let [CodeActionOrCommand::CodeAction(action)] = agreed.as_slice() else {
        panic!("the numeric context alone offers one fix: {agreed:?}");
    };
    assert!(
        action
            .edit
            .as_ref()
            .is_some_and(|edit| edit.document_changes.is_some())
    );
}

pub(super) struct RefreshDeclarations;

impl Request for RefreshDeclarations {
    type Params = ();
    type Result = ();
    const METHOD: &'static str = REFRESH_DECLARATIONS;
}

pub(super) fn rules_root(workspace: &Scratch, name: &str, backend_source: &str) -> PathBuf {
    let root = workspace.0.join(name);
    let backend = root.join("backend");
    fs::create_dir_all(&backend).unwrap();
    fs::write(
        root.join("Kagari.toml"),
        format!("[package]\nname = '{name}'\nversion = '1.0.0'\nroot = '../rules.kgr'\n[dependencies]\nbackend = {{ path = 'backend' }}\n"),
    ).unwrap();
    fs::write(
        backend.join("Kagari.toml"),
        "[package]\nname = 'backend'\nversion = '1.0.0'\nroot = 'lib.kgr'\n",
    )
    .unwrap();
    fs::write(backend.join("lib.kgr"), backend_source).unwrap();
    root
}

fn provider_consumer(workspace: &Scratch, name: &str) -> PathBuf {
    let root = workspace.package(name, SHARED_CONSUMER);
    let manifest = root.join("Kagari.toml");
    let base = fs::read_to_string(&manifest).unwrap();
    fs::write(
        &manifest,
        format!(
            "{base}[dependencies]\npublic_api = {{ package = 'provider', path = '../provider' }}\n"
        ),
    )
    .unwrap();
    root
}

fn file_changed(client: &TestLspClient, uri: Uri) {
    client.notify::<DidChangeWatchedFiles>(DidChangeWatchedFilesParams {
        changes: vec![FileEvent::new(uri, FileChangeType::CHANGED)],
    });
}

#[test]
fn library_locations_reopen_as_immutable_sources_and_navigate_again() {
    let workspace = Scratch::new();
    let mut client = TestLspClient::start_with_capabilities(
        &workspace.0,
        &[],
        Hooks::default(),
        protocol_tokens::capabilities(),
    );
    let uri = "untitled:library.kgr".parse().unwrap();
    let caller = MarkedSource::new(LOOSE);
    client.open(&uri, 1, &caller.text);
    let location = client.definition(&uri, caller.caret(0)).unwrap();
    let path = local_file_path(&location.uri).unwrap();
    assert!(!path.starts_with(&workspace.0));
    assert!(
        path.ends_with("std/collections/sequence/vec.kgr"),
        "{path:?}"
    );
    let text = fs::read_to_string(&path).unwrap();
    let original = packaged_modules()
        .iter()
        .find(|file| file.name().ends_with("/vec.kgr"))
        .unwrap();
    assert_eq!(text, original.text());
    assert!(fs::metadata(&path).unwrap().permissions().readonly());
    let tab = location.uri;
    client.open(&tab, 1, &text);
    client.change(&tab, 2, "invalid edit");
    client.save(&tab);
    let declaration = definition_at(&tab, location.range.start).text_document_position_params;
    let uses = client
        .roundtrip::<References>(ReferenceParams {
            text_document_position: declaration.clone(),
            context: ReferenceContext {
                include_declaration: false,
            },
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        })
        .unwrap()
        .unwrap();
    let [usage] = uses.as_slice() else {
        panic!("one caller in the open workspace: {uses:?}");
    };
    assert_eq!(usage.uri, uri);
    assert_eq!(usage.range.start, caller.caret(0));
    assert!(
        client
            .roundtrip::<PrepareRenameRequest>(declaration)
            .unwrap()
            .is_none()
    );
    client.notify::<DidCloseTextDocument>(DidCloseTextDocumentParams {
        text_document: TextDocumentIdentifier::new(uri),
    });
    let tokens = protocol_tokens::full(&mut client, &tab);
    assert!(!tokens["data"].as_array().unwrap().is_empty());
    let line = text
        .lines()
        .position(|line| line.starts_with("use core::option::"))
        .unwrap();
    let character = text.lines().nth(line).unwrap().find("Option").unwrap();
    let pos = Position::new(line as u32, character as u32);
    let second = client.definition(&tab, pos).unwrap();
    assert!(
        local_file_path(&second.uri)
            .unwrap()
            .ends_with("core/option.kgr")
    );
    let hover = client
        .roundtrip::<HoverRequest>(HoverParams {
            text_document_position_params: definition_at(&tab, pos).text_document_position_params,
            work_done_progress_params: Default::default(),
        })
        .unwrap()
        .unwrap();
    assert!(format!("{:?}", hover.contents).contains("Option"));
    let (line, call) = text
        .lines()
        .enumerate()
        .find(|(_, line)| line.trim() == "Vec::with_capacity(0u64)")
        .unwrap();
    let position = Position::new(line as u32, call.find("0u64").unwrap() as u32);
    let help = client
        .roundtrip::<SignatureHelpRequest>(signature_at(&tab, position))
        .unwrap()
        .unwrap();
    assert_eq!(help.active_parameter, Some(0));
    assert!(
        help.signatures[0]
            .label
            .starts_with("fn with_capacity(capacity: u64)")
    );
    assert!(
        client
            .roundtrip::<Formatting>(DocumentFormattingParams {
                text_document: TextDocumentIdentifier::new(tab),
                options: FormattingOptions::default(),
                work_done_progress_params: Default::default(),
            })
            .unwrap()
            .is_none()
    );
    assert_eq!(fs::read_to_string(path).unwrap(), text);
    client.shutdown();
}
