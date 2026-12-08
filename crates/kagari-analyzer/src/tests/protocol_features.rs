//! Slice 1.3 core IDE requests and configuration through the running LSP loop.

use super::harness::{Gate, MarkedSource, Scratch, TestLspClient, definition_at, file_uri};
use crate::main_loop::Hooks;
use lsp_server::{ErrorCode, RequestId};
use lsp_types::{
    CancelParams, CompletionContext, CompletionParams, CompletionResponse, CompletionTriggerKind,
    DidChangeConfigurationParams, DocumentFormattingParams, DocumentHighlight,
    DocumentHighlightKind, DocumentHighlightParams, DocumentRangeFormattingParams,
    DocumentSymbolParams, DocumentSymbolResponse, Documentation, FoldingRange, FoldingRangeKind,
    FoldingRangeParams, FormattingOptions, GotoDefinitionResponse, HoverContents, HoverParams,
    Location, MarkupContent, MarkupKind, NumberOrString, Position, Range, SelectionRangeParams,
    SignatureHelpContext, SignatureHelpParams, SignatureHelpTriggerKind, SymbolKind,
    TextDocumentIdentifier, TextDocumentPositionParams, TextEdit,
    notification::{Cancel, DidChangeConfiguration},
    request::{
        Completion, DocumentHighlightRequest, DocumentSymbolRequest, FoldingRangeRequest,
        Formatting, GotoDefinition, GotoTypeDefinition, GotoTypeDefinitionParams, HoverRequest,
        RangeFormatting, ResolveCompletionItem, SelectionRangeRequest, SignatureHelpRequest,
    },
};
use serde_json::json;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

const COUNTER: &str = include_str!("../../tests/fixtures/lsp/protocol-core-counter.kgr");
const FORMATTED: &str = include_str!("../../tests/fixtures/lsp/protocol-core-format.kgr");
// Formatter-check exceptions: one unnecessary space and one unfinished call, respectively.
const UNFORMATTED: &str =
    include_str!("../../tests/fixtures/lsp/protocol-core-format-unformatted.kgr");
const INCOMPLETE: &str = include_str!("../../tests/fixtures/lsp/protocol-core-signature.kgr");

#[test]
fn hover_completion_resolve_and_navigation_round_trip_on_an_open_document() {
    let workspace = Scratch::new();
    let mut client = TestLspClient::start(&workspace.0, &[], Hooks::default());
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

    let result = client
        .roundtrip::<Completion>(CompletionParams {
            text_document_position: TextDocumentPositionParams::new(document, Position::new(6, 12)),
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
            context: Some(CompletionContext {
                trigger_kind: CompletionTriggerKind::TRIGGER_CHARACTER,
                trigger_character: Some(".".into()),
            }),
        })
        .unwrap();
    let Some(CompletionResponse::List(list)) = result else {
        panic!("expected a completion list, got {result:?}");
    };
    let item = list
        .items
        .into_iter()
        .find(|item| item.label == "count")
        .expect("completion for the count field");
    assert!(item.documentation.is_none() && item.data.is_some());
    let resolved = client.roundtrip::<ResolveCompletionItem>(item).unwrap();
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
            file,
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
    client.shutdown();
}

#[test]
fn signature_help_tracks_the_outer_slot_across_incomplete_edits() {
    let workspace = Scratch::new();
    let mut client = TestLspClient::start(&workspace.0, &[], Hooks::default());
    let file = "untitled:signature.kgr".parse().unwrap();
    let source = MarkedSource::new(INCOMPLETE);
    // Admit the document first with only `pick(`, then type the nested call and comma.
    let (bare_call, _) = source.text.split_once("sum(1, 2)").unwrap();
    client.open(&file, 1, bare_call);
    for (slot, trigger) in [(0, "("), (1, ",")] {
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
            .expect("signature help while typing an outer call");
        assert_eq!(help.active_parameter, Some(slot));
        assert_eq!(
            help.signatures[0].label,
            "fn pick(first: i32, second: i32) -> i32"
        );
    }
    client.shutdown();
}

#[test]
fn syntax_and_formatting_use_the_overlay_while_definition_waits_for_discovery() {
    let workspace = Scratch::new();
    let root = workspace.package("format", FORMATTED);
    let file = file_uri(&root.join("root.kgr"));
    let document = TextDocumentIdentifier::new(file.clone());
    let query = Position::new(5, 6);
    let (discovery, hold_discovery) = Gate::new("discovery of unformatted overlay");
    let mut client = TestLspClient::start(
        &workspace.0,
        &[&root],
        Hooks {
            discovered: Some(Arc::new(move |_, id| {
                if id == 3 {
                    hold_discovery();
                }
            })),
            ..Hooks::default()
        },
    );
    client.open(&file, 1, FORMATTED);
    assert_eq!(
        client.definition(&file, query),
        Some(Location::new(file.clone(), line_range(0, 3, 9)))
    );
    client.change(&file, 2, UNFORMATTED); // Discovery #3, after initialize and open.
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
        start_character: Some(20),
        end_line: 6,
        end_character: Some(0),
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
    let text = include_str!("../../tests/fixtures/lsp/range-format-unformatted.kgr");
    client.open(&file, 1, text);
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
        client.roundtrip::<RangeFormatting>(request).unwrap(),
        Some(vec![])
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
        Some(NumberOrString::String("KG_RESOLVE_UNKNOWN_NAME".into()))
    );
    client.shutdown();
    assert_eq!(starts.load(Ordering::Relaxed), 2);
}

fn line_range(line: u32, start: u32, end: u32) -> Range {
    Range::new(Position::new(line, start), Position::new(line, end))
}
