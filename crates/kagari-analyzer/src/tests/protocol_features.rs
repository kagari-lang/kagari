//! Slice 1.3 core IDE requests and configuration through the running LSP loop.

use super::harness::{Gate, MarkedSource, Scratch, TestLspClient, definition_at, file_uri};
use crate::main_loop::Hooks;
use lsp_server::{ErrorCode, RequestId};
use lsp_types::{
    CancelParams, CompletionContext, CompletionParams, CompletionResponse, CompletionTriggerKind,
    DidChangeConfigurationParams, DidChangeWatchedFilesParams, DocumentFormattingParams,
    DocumentHighlight, DocumentHighlightKind, DocumentHighlightParams,
    DocumentRangeFormattingParams, DocumentSymbolParams, DocumentSymbolResponse, Documentation,
    FileChangeType, FileEvent, FoldingRange, FoldingRangeKind, FoldingRangeParams,
    FormattingOptions, GotoDefinitionResponse, HoverContents, HoverParams, Location, MarkupContent,
    MarkupKind, NumberOrString, ParameterLabel, Position, Range, SelectionRangeParams,
    SignatureHelpContext, SignatureHelpParams, SignatureHelpTriggerKind, SymbolKind,
    TextDocumentIdentifier, TextDocumentPositionParams, TextEdit,
    notification::{Cancel, DidChangeConfiguration, DidChangeWatchedFiles},
    request::{
        Completion, DocumentHighlightRequest, DocumentSymbolRequest, FoldingRangeRequest,
        Formatting, GotoDefinition, GotoTypeDefinition, GotoTypeDefinitionParams, HoverRequest,
        RangeFormatting, ResolveCompletionItem, SelectionRangeRequest, SignatureHelpRequest,
    },
};
use serde_json::{from_value, json};
use std::{
    fs,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

const COUNTER: &str = include_str!("../../tests/fixtures/lsp/protocol-core-counter.kgr");
const FORMATTED: &str = include_str!("../../tests/fixtures/lsp/protocol-core-format.kgr");
// Formatter-check exceptions: one unnecessary space and unfinished argument lists.
const UNFORMATTED: &str =
    include_str!("../../tests/fixtures/lsp/protocol-core-format-unformatted.kgr");
const INCOMPLETE: &str = include_str!("../../tests/fixtures/lsp/protocol-core-signature.kgr");
const GENERIC: &str = include_str!("../../tests/fixtures/lsp/protocol-signature-generic.kgr");

#[test]
fn hover_completion_resolve_and_navigation_round_trip_on_an_open_document() {
    let workspace = Scratch::new();
    let stale_list = RequestId::from("stale-completion-list".to_owned());
    let stale_resolve = RequestId::from("stale-completion-resolve".to_owned());
    let (listing, hold_list) = Gate::new("admitted completion list");
    let (resolving, hold_resolve) = Gate::new("admitted completion resolve");
    let mut client = TestLspClient::start(
        &workspace.0,
        &[],
        Hooks {
            request: Some(Arc::new({
                let stale_list = stale_list.clone();
                let stale_resolve = stale_resolve.clone();
                move |id, _| {
                    if *id == stale_list {
                        hold_list();
                    } else if *id == stale_resolve {
                        hold_resolve();
                    }
                }
            })),
            ..Hooks::default()
        },
    );
    let file = "untitled:counter.kgr".parse().unwrap();
    client.open(&file, 1, COUNTER);
    let document = TextDocumentIdentifier::new(file.clone());
    let receiver = TextDocumentPositionParams::new(document.clone(), Position::new(6, 6));

    let hover = client
        .roundtrip::<HoverRequest>(HoverParams {
            text_document_position_params: TextDocumentPositionParams::new(
                document.clone(),
                Position::new(6, 14),
            ),
            work_done_progress_params: Default::default(),
        })
        .unwrap()
        .expect("hover over the count field");
    assert_eq!(hover.range, Some(line_range(6, 12, 17)));
    assert!(matches!(
        hover.contents,
        HoverContents::Markup(MarkupContent {
            kind: MarkupKind::Markdown,
            ..
        })
    ));

    let completion = CompletionParams {
        text_document_position: TextDocumentPositionParams::new(document, Position::new(6, 12)),
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
        context: Some(CompletionContext {
            trigger_kind: CompletionTriggerKind::TRIGGER_CHARACTER,
            trigger_character: Some(".".into()),
        }),
    };
    let result = client.roundtrip::<Completion>(completion.clone()).unwrap();
    let Some(CompletionResponse::List(list)) = result else {
        panic!("expected a completion list, got {result:?}");
    };
    let item = list
        .items
        .into_iter()
        .find(|item| item.label == "count")
        .expect("completion for the count field");
    assert!(item.documentation.is_none() && item.data.is_some());
    let resolved = client
        .roundtrip::<ResolveCompletionItem>(item.clone())
        .unwrap();
    assert_eq!(
        resolved.documentation,
        Some(Documentation::MarkupContent(MarkupContent {
            kind: MarkupKind::Markdown,
            value: "The current count.".into(),
        }))
    );

    let definition = client
        .roundtrip::<GotoTypeDefinition>(GotoTypeDefinitionParams {
            text_document_position_params: receiver.clone(),
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        })
        .unwrap();
    assert_eq!(
        definition,
        Some(GotoDefinitionResponse::Scalar(Location::new(
            file.clone(),
            line_range(0, 7, 14),
        )))
    );

    let highlights = client
        .roundtrip::<DocumentHighlightRequest>(DocumentHighlightParams {
            text_document_position_params: receiver,
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        })
        .unwrap()
        .expect("highlights for the counter binding");
    assert!(highlights.contains(&DocumentHighlight {
        range: line_range(6, 4, 11),
        kind: Some(DocumentHighlightKind::READ),
    }));

    client.request_with_id::<Completion>(stale_list.clone(), completion);
    client.request_with_id::<ResolveCompletionItem>(stale_resolve.clone(), item);
    listing.wait();
    resolving.wait();
    client.change(&file, 2, &format!("{COUNTER}\n"));
    client.fence();
    listing.release();
    resolving.release();
    for id in [stale_list, stale_resolve] {
        assert_eq!(
            client.response(&id).unwrap_err().code,
            ErrorCode::ContentModified as i32
        );
    }
    client.shutdown();
}

#[test]
fn signature_help_tracks_the_outer_slot_across_incomplete_edits() {
    check_signature_edits(
        INCOMPLETE,
        "sum(1, 2)",
        "(",
        "fn pick(first: i32, second: i32) -> i32",
        [("first: i32", [8, 18]), ("second: i32", [20, 31])],
    );
}

#[test]
fn signature_help_tracks_unclosed_generic_arguments() {
    check_signature_edits(
        GENERIC,
        "i32,",
        "<",
        "Result<T, E>",
        [("T", [7, 8]), ("E", [10, 11])],
    );
}

fn check_signature_edits(
    marked: &str,
    first_argument: &str,
    opener: &str,
    label: &str,
    parameters: [(&str, [u32; 2]); 2],
) {
    let workspace = Scratch::new();
    let file = "untitled:signature.kgr".parse().unwrap();
    let source = MarkedSource::new(marked);
    let (bare, _) = source.text.split_once(first_argument).unwrap();
    for offsets in [false, true] {
        let capabilities = if offsets {
            from_value(
                json!({"textDocument": {"signatureHelp": {"signatureInformation": {
                    "parameterInformation": {"labelOffsetSupport": true}
                }}}}),
            )
            .unwrap()
        } else {
            Default::default()
        };
        let mut client = TestLspClient::start_with_capabilities(
            &workspace.0,
            &[],
            Hooks::default(),
            capabilities,
        );
        let provider = client
            .capabilities
            .signature_help_provider
            .as_ref()
            .unwrap();
        assert_eq!(
            provider.trigger_characters.as_ref().unwrap(),
            &["(", ",", "<"]
        );
        client.open(&file, 1, bare);
        for (slot, trigger) in [(0, opener), (1, ",")] {
            if slot == 1 {
                client.change(&file, 2, &source.text);
            }
            let help = client
                .roundtrip::<SignatureHelpRequest>(SignatureHelpParams {
                    text_document_position_params: TextDocumentPositionParams::new(
                        TextDocumentIdentifier::new(file.clone()),
                        source.caret(slot),
                    ),
                    work_done_progress_params: Default::default(),
                    context: Some(SignatureHelpContext {
                        trigger_kind: SignatureHelpTriggerKind::TRIGGER_CHARACTER,
                        trigger_character: Some(trigger.into()),
                        is_retrigger: slot == 1,
                        active_signature_help: None,
                    }),
                })
                .unwrap()
                .expect("signature help before typing the closer");
            assert_eq!(help.active_signature, Some(0));
            assert_eq!(help.active_parameter, Some(slot));
            let [signature] = help.signatures.as_slice() else {
                panic!("expected one signature: {help:?}");
            };
            assert_eq!(signature.label, label);
            let actual = signature.parameters.as_ref().unwrap();
            assert_eq!(actual.len(), parameters.len());
            for (parameter, (text, range)) in actual.iter().zip(parameters) {
                let expected = if offsets {
                    ParameterLabel::LabelOffsets(range)
                } else {
                    ParameterLabel::Simple(text.into())
                };
                assert_eq!(parameter.label, expected);
            }
        }
        client.shutdown();
    }
}

#[test]
fn syntax_and_formatting_use_the_overlay_while_definition_waits_for_discovery() {
    let workspace = Scratch::new();
    let root = workspace.package("format", FORMATTED);
    let file = file_uri(&root.join("root.kgr"));
    let document = TextDocumentIdentifier::new(file.clone());
    let query = Position::new(5, 6);
    let (discovery, hold_discovery) = Gate::new("save discovery of unformatted overlay");
    let mut client = TestLspClient::start_with_capabilities(
        &workspace.0,
        &[&root],
        Hooks {
            discovered: Some(Arc::new(move |_, id| {
                if id == 4 {
                    hold_discovery();
                }
            })),
            ..Hooks::default()
        },
        from_value(json!({"textDocument": {"foldingRange": {"lineFoldingOnly": true}}})).unwrap(),
    );
    client.open(&file, 1, FORMATTED);
    assert_eq!(
        client.definition(&file, query),
        Some(Location::new(file.clone(), line_range(0, 3, 9)))
    );
    client.change(&file, 2, UNFORMATTED);
    client.save(&file); // The body edit reuses committed disk inputs. Save acquires them again.
    discovery.wait();
    let id = RequestId::from("definition-behind-format-discovery".to_owned());
    client.request_with_id::<GotoDefinition>(id.clone(), definition_at(&file, query));

    let symbols = client
        .roundtrip::<DocumentSymbolRequest>(DocumentSymbolParams {
            text_document: document.clone(),
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        })
        .unwrap();
    let Some(DocumentSymbolResponse::Nested(symbols)) = symbols else {
        panic!("expected document symbols, got {symbols:?}");
    };
    let caller = symbols
        .iter()
        .find(|symbol| symbol.name == "caller")
        .unwrap();
    assert_eq!(caller.kind, SymbolKind::FUNCTION);
    assert_eq!(caller.selection_range, line_range(4, 3, 9));

    let folds = client
        .roundtrip::<FoldingRangeRequest>(FoldingRangeParams {
            text_document: document.clone(),
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        })
        .unwrap()
        .expect("folds for function bodies");
    assert!(folds.contains(&FoldingRange {
        start_line: 4,
        start_character: None,
        end_line: 5,
        end_character: None,
        kind: Some(FoldingRangeKind::Region),
        collapsed_text: None,
    }));

    let selections = client
        .roundtrip::<SelectionRangeRequest>(SelectionRangeParams {
            text_document: document.clone(),
            positions: vec![query],
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        })
        .unwrap()
        .expect("selection chain for the call");
    let [selection] = selections.as_slice() else {
        panic!("expected one selection chain, got {selections:?}");
    };
    assert_eq!(selection.range, line_range(5, 4, 10));
    assert_eq!(
        selection.parent.as_ref().unwrap().range,
        line_range(5, 4, 13)
    );

    let formatting = DocumentFormattingParams {
        text_document: document,
        options: FormattingOptions {
            tab_size: 4,
            insert_spaces: true,
            ..FormattingOptions::default()
        },
        work_done_progress_params: Default::default(),
    };
    assert_eq!(
        client.roundtrip::<Formatting>(formatting.clone()).unwrap(),
        Some(vec![TextEdit::new(line_range(5, 11, 12), String::new())])
    );

    // Prove the definition was still pending when the syntax replies arrived.
    client.notify::<Cancel>(CancelParams {
        id: NumberOrString::String("definition-behind-format-discovery".into()),
    });
    assert_eq!(
        client.response(&id).unwrap_err().code,
        ErrorCode::RequestCanceled as i32
    );
    discovery.release();

    client.change(&file, 3, FORMATTED);
    assert_eq!(
        client.roundtrip::<Formatting>(formatting.clone()).unwrap(),
        Some(vec![])
    );
    client.change(&file, 4, &MarkedSource::new(INCOMPLETE).text);
    assert_eq!(
        client.roundtrip::<Formatting>(formatting).unwrap(),
        Some(vec![])
    );
    client.shutdown();
}

#[test]
fn range_formatting_expands_a_utf16_selection_to_its_statement() {
    let workspace = Scratch::new();
    let mut client = TestLspClient::start(&workspace.0, &[], Hooks::default());
    let file = "untitled:format-range.kgr".parse().unwrap();
    // Deliberately unformatted spacing on both the selected and neighboring statement.
    let text =
        include_str!("../../tests/fixtures/lsp/range-format-unformatted.kgr").replace('\n', "\r\n");
    client.open(&file, 1, &text);
    let request = DocumentRangeFormattingParams {
        text_document: TextDocumentIdentifier::new(file.clone()),
        range: line_range(1, 30, 34),
        options: FormattingOptions {
            tab_size: 4,
            insert_spaces: true,
            ..Default::default()
        },
        work_done_progress_params: Default::default(),
    };
    assert_eq!(
        client
            .roundtrip::<RangeFormatting>(request.clone())
            .unwrap(),
        Some(vec![TextEdit::new(
            line_range(1, 14, 34),
            "val greeting = \"你好😀\";".into(),
        )])
    );

    let formatted = text.replace("greeting=", "greeting = ");
    client.change(&file, 2, &formatted);
    assert_eq!(
        client
            .roundtrip::<RangeFormatting>(request.clone())
            .unwrap(),
        Some(vec![])
    );

    let malformed = format!("{text}fn unfinished(");
    client.change(&file, 3, &malformed);
    let edit = client
        .roundtrip::<RangeFormatting>(request.clone())
        .unwrap()
        .unwrap();
    assert_eq!(edit.len(), 1);
    assert_eq!(
        edit[0].range,
        Range::new(Position::new(0, 0), Position::new(3, 1))
    );
    assert!(edit[0].new_text.contains("val greeting = \"你好😀\";"));
    assert!(!edit[0].new_text.contains("unfinished"));
    let crossing = DocumentRangeFormattingParams {
        range: Range::new(request.range.start, Position::new(4, 6)),
        ..request
    };
    assert_eq!(
        client.roundtrip::<RangeFormatting>(crossing).unwrap(),
        Some(vec![])
    );
    client.shutdown();
}

#[test]
fn formatting_merges_root_style_client_width_and_request_indentation() {
    let workspace = Scratch::new();
    let source = include_str!("../../tests/fixtures/lsp/project-format-unformatted.kgr");
    let root = workspace.package("format", source);
    let file = file_uri(&root.join("root.kgr"));
    let config = root.join("Kagari.tools.toml");
    fs::write(&config, "[format]\nmax_width = 28\nindent_style = 'spaces'\nnewline = 'crlf'\n[lint]\nunused_binding = 'allow'\n").unwrap();
    let discoveries = Arc::new(AtomicUsize::new(0));
    let mut client = TestLspClient::start(
        &workspace.0,
        &[&root],
        Hooks {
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
    client.open(&file, 1, source);
    let position = Position::new(0, 3);
    let definition = client.definition(&file, position);
    let before = discoveries.load(Ordering::Relaxed);
    let tab_options = FormattingOptions {
        tab_size: 3,
        insert_spaces: false,
        ..Default::default()
    };
    let document = TextDocumentIdentifier::new(file.clone());
    let full = DocumentFormattingParams {
        text_document: document.clone(),
        options: tab_options.clone(),
        work_done_progress_params: Default::default(),
    };
    let initial = client
        .roundtrip::<Formatting>(full.clone())
        .unwrap()
        .unwrap();
    assert_eq!(initial.len(), 1);
    assert!(
        initial[0]
            .new_text
            .contains("\r\n\tconsume(\r\n\t\tfirst_argument,\r\n"),
        "{initial:?}"
    );
    let range = DocumentRangeFormattingParams {
        text_document: document,
        range: line_range(0, 3, 9),
        options: tab_options,
        work_done_progress_params: Default::default(),
    };
    let ranged = client
        .roundtrip::<RangeFormatting>(range.clone())
        .unwrap()
        .unwrap();
    assert_eq!(ranged.len(), 1);
    assert!(
        ranged[0]
            .new_text
            .contains("\r\n\tconsume(\r\n\t\tfirst_argument,\r\n"),
        "{ranged:?}"
    );

    client.notify::<DidChangeConfiguration>(DidChangeConfigurationParams {
        settings: json!({"kagari":{"format":{"maxWidth": 100}}}),
    });
    let wide = client
        .roundtrip::<Formatting>(full.clone())
        .unwrap()
        .unwrap();
    assert!(
        wide[0]
            .new_text
            .contains("\r\n\tconsume(first_argument, second_argument, third_argument);\r\n"),
        "{wide:?}"
    );
    client.notify::<DidChangeConfiguration>(DidChangeConfigurationParams {
        settings: json!({"kagari":{"format":{"maxWidth": 19}}}),
    });
    assert_eq!(
        client.roundtrip::<RangeFormatting>(range).unwrap_err().code,
        ErrorCode::RequestFailed as i32
    );
    client.notify::<DidChangeConfiguration>(DidChangeConfigurationParams {
        settings: json!({"kagari":{"format":{"maxWidth": null}}}),
    });
    assert_eq!(
        client
            .roundtrip::<Formatting>(full.clone())
            .unwrap()
            .unwrap(),
        initial
    );

    fs::write(&config, "[format]\nmax_width = 100\nnewline = 'crlf'\n").unwrap();
    client.notify::<DidChangeWatchedFiles>(DidChangeWatchedFilesParams {
        changes: vec![FileEvent::new(file_uri(&config), FileChangeType::CHANGED)],
    });
    assert_eq!(client.roundtrip::<Formatting>(full).unwrap().unwrap(), wide);
    assert_eq!(client.definition(&file, position), definition);
    assert_eq!(discoveries.load(Ordering::Relaxed), before);
    client.shutdown();
}

#[test]
fn formatting_discards_an_edit_for_superseded_document_bytes() {
    let workspace = Scratch::new();
    let request_id = RequestId::from("stale-format".to_owned());
    let (started, hold_request) = Gate::new("admitted formatting request");
    let held = request_id.clone();
    let mut client = TestLspClient::start(
        &workspace.0,
        &[],
        Hooks {
            request: Some(Arc::new(move |id, _| {
                if id == &held {
                    hold_request();
                }
            })),
            ..Hooks::default()
        },
    );
    let file = "untitled:stale-format.kgr".parse().unwrap();
    client.open(&file, 1, UNFORMATTED);
    let request = DocumentFormattingParams {
        text_document: TextDocumentIdentifier::new(file.clone()),
        options: FormattingOptions {
            tab_size: 4,
            insert_spaces: true,
            ..Default::default()
        },
        work_done_progress_params: Default::default(),
    };
    client.request_with_id::<Formatting>(request_id.clone(), request);
    started.wait();
    client.change(&file, 2, FORMATTED);
    client.fence();
    started.release();
    assert_eq!(
        client.response(&request_id).unwrap_err().code,
        ErrorCode::ContentModified as i32
    );
    client.shutdown();
}

#[test]
fn configuration_restarts_debounced_diagnostics_but_rejects_invalid_updates() {
    let workspace = Scratch::new();
    let file = "untitled:configuration.kgr".parse().unwrap();
    let source = MarkedSource::new(include_str!("../../tests/fixtures/lsp/shift-after.kgr"));
    let (diagnostics, hold_diagnostics) = Gate::new("first diagnostic run before configuration");
    let starts = Arc::new(AtomicUsize::new(0));
    let mut client = TestLspClient::start(
        &workspace.0,
        &[],
        Hooks {
            diagnostic: Some(Arc::new({
                let starts = starts.clone();
                move |_| {
                    if starts.fetch_add(1, Ordering::Relaxed) == 0 {
                        hold_diagnostics();
                    }
                }
            })),
            ..Hooks::default()
        },
    );
    client.open(&file, 1, &source.text);
    diagnostics.wait();

    // The long debounce cancels the first run without scheduling another. The
    // invalid update must not schedule a run; only the final valid update can.
    for settings in [
        json!({"debounceMs": 3_600_000}),
        json!({"debounceMs": 0, "maxCheckThreads": 0}),
        json!({"debounceMs": 0}),
    ] {
        client.notify::<DidChangeConfiguration>(DidChangeConfigurationParams { settings });
    }
    client.fence();
    diagnostics.release();
    let publication = client.wait_diagnostics(&file, 1);
    assert_eq!(
        publication.diagnostics[0].code,
        Some(NumberOrString::String("E0101".into()))
    );
    client.shutdown();
    assert_eq!(starts.load(Ordering::Relaxed), 2);
}

fn line_range(line: u32, start: u32, end: u32) -> Range {
    Range::new(Position::new(line, start), Position::new(line, end))
}
