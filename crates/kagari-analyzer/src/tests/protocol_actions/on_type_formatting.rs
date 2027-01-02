//! Standard on-type requests use the post-keystroke overlay, not a version on the wire.

use super::{apply, find_range};
use crate::{
    main_loop::Hooks,
    tests::harness::{Gate, Scratch, TestLspClient, file_uri},
};
use lsp_server::{ErrorCode, RequestId};
use lsp_types::{
    DidChangeTextDocumentParams, DocumentOnTypeFormattingOptions, DocumentOnTypeFormattingParams,
    FormattingOptions, Position, Range, TextDocumentContentChangeEvent, TextDocumentIdentifier,
    TextDocumentPositionParams, TextEdit, Uri, VersionedTextDocumentIdentifier,
    notification::DidChangeTextDocument, request::OnTypeFormatting,
};
use std::{fmt::Write, sync::Arc, thread, time::Instant};

// Spacing is deliberately noncanonical even around the rejected triggers.
const SOURCE: &str = include_str!("../../../tests/fixtures/lsp/protocol-on-type-unformatted.kgr");

fn params(file: &Uri, position: Position, ch: &str) -> DocumentOnTypeFormattingParams {
    DocumentOnTypeFormattingParams {
        text_document_position: TextDocumentPositionParams::new(
            TextDocumentIdentifier::new(file.clone()),
            position,
        ),
        ch: ch.into(),
        options: FormattingOptions {
            tab_size: 4,
            insert_spaces: true,
            ..Default::default()
        },
    }
}

#[test]
fn only_semicolon_and_close_brace_are_registered_and_the_caret_must_follow_the_trigger() {
    let scratch = Scratch::new();
    let mut client = TestLspClient::start(&scratch.0, &[], Hooks::default());
    assert_eq!(
        client.capabilities.document_on_type_formatting_provider,
        Some(DocumentOnTypeFormattingOptions {
            first_trigger_character: ";".into(),
            more_trigger_character: Some(vec!["}".into()]),
        })
    );
    let file = "untitled:unicode.kgr".parse().unwrap();
    let text = SOURCE.replace('\n', "\r\n");
    client.open(&file, 1, &text);
    for (position, ch) in [
        (Position::new(2, 0), "\n"),
        (Position::new(1, 28), ";"),
        (Position::new(1, 29), "}"),
    ] {
        assert_eq!(
            client
                .roundtrip::<OnTypeFormatting>(params(&file, position, ch))
                .unwrap(),
            Some(vec![]),
            "{ch:?} at {position:?}"
        );
    }
    // The surrogate pair in the leading comment shifts both the caret and edit columns.
    let edits = client
        .roundtrip::<OnTypeFormatting>(params(&file, Position::new(1, 29), ";"))
        .unwrap()
        .unwrap();
    assert_eq!(
        edits,
        [TextEdit::new(
            Range::new(Position::new(1, 26), Position::new(1, 27)),
            " = ".into()
        )]
    );
    let formatted = apply(&text, edits);
    assert_eq!(formatted, text.replace("greeting=", "greeting = "));
    client.change(&file, 2, &formatted);
    assert_eq!(
        client
            .roundtrip::<OnTypeFormatting>(params(&file, Position::new(1, 31), ";"))
            .unwrap(),
        Some(vec![])
    );
    client.shutdown();
}

#[test]
fn close_brace_formats_only_a_complete_small_unit_and_preserves_crlf() {
    let scratch = Scratch::new();
    let mut client = TestLspClient::start(&scratch.0, &[], Hooks::default());
    let file = "untitled:brace.kgr".parse().unwrap();
    let text = SOURCE.replace('\n', "\r\n");
    client.open(&file, 1, &text);
    let block = "if true{val count=1;}";
    let edits = client
        .roundtrip::<OnTypeFormatting>(params(&file, find_range(&text, block).end, "}"))
        .unwrap()
        .unwrap();
    assert_eq!(
        edits,
        [TextEdit::new(
            find_range(&text, "{val count=1;"),
            " {\r\n        val count = 1;\r\n    ".into()
        )]
    );
    assert_eq!(
        apply(&text, edits),
        text.replace(block, "if true {\r\n        val count = 1;\r\n    }")
    );
    // Closing a literal must not format the enclosing binding past the caret.
    let literal = find_range(&text, "Point{x:1}").end;
    assert_eq!(
        client
            .roundtrip::<OnTypeFormatting>(params(&file, literal, "}"))
            .unwrap(),
        Some(vec![])
    );
    let large = format!("fn main() {{\n{}}}\n", "    val count=1;\n".repeat(64));
    client.change(&file, 2, &large);
    let end = find_range(&large, "}").end;
    assert_eq!(
        client
            .roundtrip::<OnTypeFormatting>(params(&file, end, "}"))
            .unwrap(),
        Some(vec![])
    );
    client.shutdown();
}

#[test]
fn literal_comment_interpolation_and_recovered_tokens_never_format_their_owner() {
    let scratch = Scratch::new();
    let mut client = TestLspClient::start(&scratch.0, &[], Hooks::default());
    let file = "untitled:guards.kgr".parse().unwrap();
    client.open(&file, 1, SOURCE);
    for prefix in [
        "[1;",
        "text;",
        "\"text;\";",
        "r#\"raw; }\"#;",
        "\"hello {message}\";",
        "raw;",
        "raw; }",
        "line;",
        "line; }",
        "block;",
        "block; }",
        "{message}",
    ] {
        let position = find_range(SOURCE, prefix).end;
        let ch = &prefix[prefix.len() - 1..];
        assert_eq!(
            client
                .roundtrip::<OnTypeFormatting>(params(&file, position, ch))
                .unwrap(),
            Some(vec![]),
            "{prefix}"
        );
    }
    let broken = SOURCE.replace("count=1;", "count=1+;");
    client.change(&file, 2, &broken);
    for (prefix, ch) in [("count=1+;", ";"), ("count=1+;}", "}")] {
        let position = find_range(&broken, prefix).end;
        assert_eq!(
            client
                .roundtrip::<OnTypeFormatting>(params(&file, position, ch))
                .unwrap(),
            Some(vec![]),
            "{prefix}"
        );
    }
    // Explicit range recovery can widen to a complete item before an unrelated error.
    // On type, even the otherwise eligible greeting must not trigger that rewrite.
    client.change(&file, 3, &format!("{SOURCE}fn unfinished("));
    assert_eq!(
        client
            .roundtrip::<OnTypeFormatting>(params(&file, Position::new(1, 29), ";"))
            .unwrap(),
        Some(vec![])
    );
    client.shutdown();
}

#[test]
fn held_reply_expires_on_same_text_version_advance_and_same_version_reopen() {
    let scratch = Scratch::new();
    let file = "untitled:held.kgr".parse().unwrap();
    let (advance, hold_advance) = Gate::new("on-type version advance");
    let (reopen, hold_reopen) = Gate::new("on-type reopen");
    let mut client = TestLspClient::start(
        &scratch.0,
        &[],
        Hooks {
            request: Some(Arc::new(move |id, _| {
                if *id == RequestId::from(101) {
                    hold_advance();
                } else if *id == RequestId::from(102) {
                    hold_reopen();
                }
            })),
            ..Hooks::default()
        },
    );
    client.open(&file, 1, SOURCE);
    let request = params(&file, Position::new(1, 29), ";");
    for (id, gate) in [(101, advance), (102, reopen)] {
        let id = RequestId::from(id);
        client.request_with_id::<OnTypeFormatting>(id.clone(), request.clone());
        gate.wait();
        if id == RequestId::from(101) {
            client.change(&file, 2, SOURCE);
        } else {
            client.close(&file);
            client.open(&file, 2, SOURCE);
        }
        client.fence();
        gate.release();
        assert_eq!(
            client.response(&id).unwrap_err().code,
            ErrorCode::ContentModified as i32
        );
    }
    let edits = client
        .roundtrip::<OnTypeFormatting>(request)
        .unwrap()
        .unwrap();
    assert_eq!(
        apply(SOURCE, edits),
        SOURCE.replace("greeting=", "greeting = ")
    );
    client.shutdown();
}

#[test]
fn large_overlay_formats_on_the_syntax_lane_while_project_discovery_is_blocked() {
    type_at_end_of_overlay(900, true, 1);
    type_at_end_of_overlay(4096, false, 1);
}

#[test]
#[ignore = "local latency samples; run alone with --ignored --nocapture"]
fn measure_incremental_typing_latency() {
    type_at_end_of_overlay(0, true, 21);
    type_at_end_of_overlay(900, true, 21);
    type_at_end_of_overlay(4096, false, 21);
}

fn type_at_end_of_overlay(helpers: u32, within_budget: bool, rounds: i32) {
    let scratch = Scratch::new();
    let root = scratch.package("typing", SOURCE);
    let file = file_uri(&root.join("root.kgr"));
    let mut prefix = String::new();
    for i in 0..helpers {
        writeln!(prefix, "fn helper{i}() -> i32 {{\n    {i}\n}}\n").unwrap();
    }
    let line = helpers * 4 + 1;
    let dirty = format!("{prefix}fn main() {{\n    val value=1\n}}\n");
    let clean = dirty.replace("value=1", "value = 1");
    let brace = format!("{prefix}fn main(){{\n");
    let spacing = TextEdit::new(
        Range::new(Position::new(line, 13), Position::new(line, 14)),
        " = ".into(),
    );
    let before_block = Position::new(line - 1, 9);
    let space = TextEdit::new(Range::new(before_block, before_block), " ".into());
    let (discovery, hold) = Gate::new("project discovery during on-type formatting");
    let mut client = TestLspClient::start(
        &scratch.0,
        &[&root],
        Hooks {
            discovered: Some(Arc::new(move |_, _| hold())),
            request: Some(Arc::new(|_, views| {
                assert!(views.is_empty());
                assert!(
                    thread::current()
                        .name()
                        .unwrap()
                        .starts_with("kagari-syntax-")
                );
            })),
            ..Hooks::default()
        },
    );
    discovery.wait();
    client.open(&file, 1, SOURCE);
    let mut version = 1;
    for round in 0..rounds {
        for (input, at, ch, expected) in [
            (&dirty, Position::new(line, 15), ";", Some(&spacing)),
            (&clean, Position::new(line, 17), ";", None),
            (&brace, Position::new(line - 1, 10), "}", Some(&space)),
        ] {
            version += 1;
            client.change(&file, version, input);
            client.fence();
            version += 1;

            let change = DidChangeTextDocumentParams {
                text_document: VersionedTextDocumentIdentifier::new(file.clone(), version),
                content_changes: vec![TextDocumentContentChangeEvent {
                    range: Some(Range::new(at, at)),
                    range_length: None,
                    text: ch.into(),
                }],
            };
            let request = params(&file, Position::new(at.line, at.character + 1), ch);
            let start = Instant::now();
            client.notify::<DidChangeTextDocument>(change);
            let edits = client
                .roundtrip::<OnTypeFormatting>(request)
                .unwrap()
                .unwrap();
            let elapsed = start.elapsed();
            let expected = expected.filter(|_| within_budget).cloned();
            assert_eq!(
                edits,
                expected.as_slice(),
                "helpers={helpers} {ch} at {at:?}"
            );
            eprintln!(
                "helpers={helpers} ch={ch} bytes={} round={round} edits={} us={}",
                input.len() + 1,
                edits.len(),
                elapsed.as_micros()
            );
        }
    }
    discovery.release();
    client.shutdown();
}
