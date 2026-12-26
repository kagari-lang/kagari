use super::harness::{Gate, Scratch, TestLspClient, file_uri};
use crate::main_loop::Hooks;
use kagari_source::line_index::{LineIndex, PositionEncoding};
use lsp_server::{ErrorCode, RequestId};
use lsp_types::{
    ClientCapabilities, DidChangeTextDocumentParams, DidCloseTextDocumentParams, Position, Range,
    SemanticTokenModifier, SemanticTokenType, SemanticTokensClientCapabilities,
    SemanticTokensClientCapabilitiesRequests, SemanticTokensDeltaParams, SemanticTokensFullOptions,
    SemanticTokensParams, SemanticTokensRangeParams, SemanticTokensServerCapabilities,
    TextDocumentClientCapabilities, TextDocumentContentChangeEvent, TextDocumentIdentifier,
    TokenFormat, Uri, VersionedTextDocumentIdentifier,
    notification::{DidChangeTextDocument, DidCloseTextDocument},
    request::{
        SemanticTokensFullDeltaRequest, SemanticTokensFullRequest, SemanticTokensRangeRequest,
    },
};
use serde_json::Value;
use std::sync::Arc;

const SOURCE: &str = include_str!("../../tests/fixtures/lsp/semantic-tokens.kgr");

pub(super) fn capabilities() -> ClientCapabilities {
    ClientCapabilities {
        text_document: Some(TextDocumentClientCapabilities {
            semantic_tokens: Some(SemanticTokensClientCapabilities {
                requests: SemanticTokensClientCapabilitiesRequests {
                    range: Some(true),
                    full: Some(SemanticTokensFullOptions::Delta { delta: Some(true) }),
                },
                token_types: [
                    "namespace",
                    "type",
                    "struct",
                    "enum",
                    "enumMember",
                    "interface",
                    "typeParameter",
                    "function",
                    "method",
                    "parameter",
                    "variable",
                    "property",
                    "keyword",
                    "operator",
                    "string",
                    "number",
                    "comment",
                ]
                .into_iter()
                .map(SemanticTokenType::new)
                .collect(),
                token_modifiers: [
                    "declaration",
                    "definition",
                    "readonly",
                    "static",
                    "async",
                    "defaultLibrary",
                    "modification",
                ]
                .into_iter()
                .map(SemanticTokenModifier::new)
                .collect(),
                formats: vec![TokenFormat::RELATIVE],
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    }
}

pub(super) fn full(client: &mut TestLspClient, uri: &Uri) -> Value {
    let request = client.request::<SemanticTokensFullRequest>(full_params(uri));
    client.response(&request).unwrap()
}

fn full_params(uri: &Uri) -> SemanticTokensParams {
    SemanticTokensParams {
        text_document: TextDocumentIdentifier::new(uri.clone()),
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
    }
}

fn delta(client: &mut TestLspClient, uri: &Uri, previous: &Value) -> Value {
    let request = client.request::<SemanticTokensFullDeltaRequest>(SemanticTokensDeltaParams {
        text_document: TextDocumentIdentifier::new(uri.clone()),
        previous_result_id: previous["resultId"].as_str().unwrap().into(),
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
    });
    client.response(&request).unwrap()
}

fn pos(offset: usize) -> Position {
    let selected = LineIndex::new(SOURCE)
        .position(SOURCE, offset, PositionEncoding::Utf16)
        .unwrap();
    Position::new(
        selected.line.try_into().unwrap(),
        selected.character.try_into().unwrap(),
    )
}

fn integers(data: &Value) -> Vec<u32> {
    data.as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_u64().unwrap().try_into().unwrap())
        .collect()
}

fn decoded(data: &[u32]) -> impl Iterator<Item = (Position, u32, u32, u32)> + '_ {
    let mut line = 0;
    let mut character = 0;
    let (tokens, remainder) = data.as_chunks::<5>();
    assert!(remainder.is_empty());
    tokens.iter().map(move |token| {
        line += token[0];
        character = if token[0] == 0 {
            character + token[1]
        } else {
            token[1]
        };
        (Position::new(line, character), token[2], token[3], token[4])
    })
}

#[test]
fn semantic_tokens_negotiate_legend_and_apply_raw_wire_delta_after_utf16_edit() {
    let workspace = Scratch::new();
    let uri = "untitled:tokens.kgr".parse().unwrap();
    let mut client =
        TestLspClient::start_with_capabilities(&workspace.0, &[], Hooks::default(), capabilities());
    let Some(SemanticTokensServerCapabilities::SemanticTokensOptions(options)) =
        &client.capabilities.semantic_tokens_provider
    else {
        panic!("expected static negotiated semantic-token options");
    };
    let legend = options.legend.clone();
    assert_eq!(options.range, Some(true));
    assert_eq!(
        options.full,
        Some(SemanticTokensFullOptions::Delta { delta: Some(true) })
    );
    assert!(
        !legend
            .token_types
            .iter()
            .any(|kind| kind.as_str() == "trait")
    );
    assert!(
        !legend
            .token_modifiers
            .iter()
            .any(|modifier| matches!(modifier.as_str(), "host" | "native" | "mutable"))
    );
    client.open(&uri, 1, SOURCE);
    let before = full(&mut client, &uri);
    let before_data = integers(&before["data"]);
    let measure = pos(SOURCE.find("Measure").unwrap());
    let found = decoded(&before_data)
        .find(|(start, _, _, _)| *start == measure)
        .unwrap();
    assert_eq!(legend.token_types[found.2 as usize].as_str(), "interface");
    assert!(
        decoded(&before_data)
            .all(|(_, _, _, modifiers)| modifiers < (1 << legend.token_modifiers.len()))
    );

    let has = |text: &str, modifier: &str| {
        let expected = pos(SOURCE.find(text).unwrap());
        let bit = legend
            .token_modifiers
            .iter()
            .position(|m| m.as_str() == modifier)
            .unwrap();
        let (_, _, _, mask) = decoded(&before_data)
            .find(|(start, _, _, _)| *start == expected)
            .unwrap();
        mask & (1 << bit) != 0
    };
    assert!(has("Maybe<i32>", "defaultLibrary"));
    assert!(!has("Option)", "defaultLibrary"));
    assert!(has("total +=", "modification"));
    assert!(!has("total = ACTIVE", "modification"));

    let emoji = pos(SOURCE.find("\"中😀\"").unwrap() + "\"中".len());
    let offset = SOURCE.find("16)").unwrap();
    let edit = Range::new(pos(offset), pos(offset + 2));
    let request = client.request::<SemanticTokensRangeRequest>(SemanticTokensRangeParams {
        text_document: TextDocumentIdentifier::new(uri.clone()),
        range: Range::new(emoji, edit.end),
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
    });
    let viewport = client.response(&request).unwrap();
    assert!(viewport["resultId"].is_null());
    let viewport_data = integers(&viewport["data"]);
    let viewport_tokens: Vec<_> = decoded(&viewport_data).collect();
    assert_eq!(viewport_tokens.first().unwrap().0, emoji);
    assert!(viewport_tokens.iter().all(|(start, length, _, _)| {
        start.line == emoji.line
            && start.character >= emoji.character
            && start.character + *length <= edit.end.character
    }));

    client.notify::<DidChangeTextDocument>(DidChangeTextDocumentParams {
        text_document: VersionedTextDocumentIdentifier::new(uri.clone(), 2),
        content_changes: vec![TextDocumentContentChangeEvent {
            range: Some(edit),
            range_length: None,
            text: "1600 + 2".into(),
        }],
    });
    let changed = delta(&mut client, &uri, &before);
    let mut applied = before_data;
    let edits = changed["edits"].as_array().unwrap();
    assert!(!edits.is_empty());
    for edit in edits.iter().rev() {
        let start = edit["start"].as_u64().unwrap() as usize;
        let deleted = edit["deleteCount"].as_u64().unwrap() as usize;
        assert!(start > 0 && start.is_multiple_of(5) && deleted.is_multiple_of(5));
        let added = edit.get("data").map(integers).unwrap_or_default();
        applied.splice(start..start + deleted, added);
    }
    let latest = full(&mut client, &uri);
    assert_eq!(applied, integers(&latest["data"]));
    assert_eq!(
        delta(&mut client, &uri, &latest)["edits"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    assert_eq!(delta(&mut client, &uri, &before)["data"], latest["data"]);
    client.shutdown();
}

#[test]
fn closing_and_reopening_evicts_history_and_rejects_in_flight_token_results() {
    let workspace = Scratch::new();
    let root = workspace.package("token-cache", SOURCE);
    let uri = file_uri(&root.join("root.kgr"));
    let (worker, hold_worker) = Gate::new("semantic token worker retained old open document");
    let request_id = RequestId::from(70);
    let gate_id = request_id.clone();
    let mut client_caps = capabilities();
    client_caps
        .text_document
        .as_mut()
        .unwrap()
        .semantic_tokens
        .as_mut()
        .unwrap()
        .token_modifiers = vec![SemanticTokenModifier::new("mutable")];
    let mut client = TestLspClient::start_with_capabilities(
        &workspace.0,
        &[&root],
        Hooks {
            request: Some(Arc::new(move |id, _| {
                if *id == gate_id {
                    hold_worker();
                }
            })),
            ..Hooks::default()
        },
        client_caps,
    );
    client.open(&uri, 1, SOURCE);
    let original = full(&mut client, &uri);
    // No modification bit was negotiated. Reads and writes both carry
    // the mutable binding property, but the receiver remains a val.
    let data = integers(&original["data"]);
    for (text, expected) in [
        ("total = ACTIVE", 1),
        ("total +=", 1),
        ("counter.total =", 0),
    ] {
        let at = pos(SOURCE.find(text).unwrap());
        let (_, _, _, mask) = decoded(&data)
            .find(|(position, _, _, _)| *position == at)
            .unwrap();
        assert_eq!(mask, expected, "{text}");
    }
    client.request_with_id::<SemanticTokensFullRequest>(request_id.clone(), full_params(&uri));
    worker.wait();
    client.notify::<DidCloseTextDocument>(DidCloseTextDocumentParams {
        text_document: TextDocumentIdentifier::new(uri.clone()),
    });
    client.open(&uri, 1, SOURCE);
    let reopened = delta(&mut client, &uri, &original);
    assert_eq!(reopened["data"], original["data"]);
    worker.release();
    assert_eq!(
        client.response(&request_id).unwrap_err().code,
        ErrorCode::ContentModified as i32
    );
    client.shutdown();
}
