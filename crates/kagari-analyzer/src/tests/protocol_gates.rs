//! Slice 1.2 gates at the client/server boundary.

use super::harness::{Gate, MarkedSource, Scratch, TestLspClient, definition_at, file_uri};
use crate::{
    main_loop::Hooks,
    state::{ContextKey, ContextVersion},
};
use crossbeam_channel::unbounded;
use lsp_server::{ErrorCode, RequestId};
use lsp_types::{
    CancelParams, DidChangeTextDocumentParams, DidSaveTextDocumentParams, Location, NumberOrString,
    Position, Range, TextDocumentContentChangeEvent, TextDocumentIdentifier,
    VersionedTextDocumentIdentifier,
    notification::{Cancel, DidChangeTextDocument, DidSaveTextDocument},
    request::GotoDefinition,
};
use serde_json::Value;
use std::{
    fs,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const BEFORE: &str = include_str!("../../tests/fixtures/lsp/shift-before.kgr");
const AFTER: &str = include_str!("../../tests/fixtures/lsp/shift-after.kgr");
const GRAPH_ROOT: &str = include_str!("../../tests/fixtures/lsp/graph-root.kgr");
const GRAPH_WITH_CHILD: &str = include_str!("../../tests/fixtures/lsp/graph-with-child.kgr");
const GRAPH_RECOVERY: &str = include_str!("../../tests/fixtures/lsp/graph-parent-recovery.kgr");
const GRAPH_CONSUMER: &str = include_str!("../../tests/fixtures/lsp/graph-consumer.kgr");
const GRAPH_CHILD: &str = include_str!("../../tests/fixtures/lsp/graph-child.kgr");

#[test]
fn superseded_definition_cannot_resolve_a_different_symbol_at_the_same_utf16_position() {
    let workspace = Scratch::new();
    let before = MarkedSource::new(BEFORE);
    let after = MarkedSource::new(AFTER);
    let position = before.caret(0);
    assert_eq!(position, Position::new(5, 12)); // CJK: one unit; emoji: two.
    assert_eq!(position, after.caret(0));

    let file: lsp_types::Uri = "untitled:shift.kgr".parse().unwrap();
    let foo = Location::new(
        file.clone(),
        Range::new(Position::new(0, 3), Position::new(0, 6)),
    );
    let bar = Location::new(
        file.clone(),
        Range::new(Position::new(2, 3), Position::new(2, 6)),
    );
    let (old, hold_old) = Gate::new("G1 semantic build dequeued");
    let mut client = TestLspClient::start(
        &workspace.0,
        &[],
        Hooks {
            build: Some(Arc::new(move |key, version| {
                if *key == ContextKey::Rootless && version == ContextVersion(2) {
                    hold_old();
                }
            })),
            ..Hooks::default()
        },
    );
    client.open(&file, 0, &after.text);
    assert_eq!(client.definition(&file, after.caret(1)), Some(foo.clone()));
    client.change(&file, 1, &before.text); // G1, now queued in the coordinator.
    old.wait();
    let request = client.request::<GotoDefinition>(definition_at(&file, position));
    client.notify::<DidChangeTextDocument>(DidChangeTextDocumentParams {
        text_document: VersionedTextDocumentIdentifier::new(file.clone(), 2),
        content_changes: vec![
            TextDocumentContentChangeEvent {
                range: Some(Range::new(position, Position::new(5, 15))),
                range_length: Some(3),
                text: "bar".into(),
            },
            // Replace the next line, including the indentation. Excess UTF-16
            // columns clamp without consuming the newline.
            TextDocumentContentChangeEvent {
                range: Some(Range::new(Position::new(6, 0), Position::new(6, 100))),
                range_length: None,
                text: "    foo();\n    missing_after;".into(),
            },
        ],
    });
    assert_eq!(
        client.response(&request).unwrap_err().code,
        ErrorCode::ContentModified as i32
    );
    old.release();
    assert_eq!(client.definition(&file, position), Some(bar));
    assert_eq!(client.definition(&file, after.caret(1)), Some(foo));
    let diagnostics = client.wait_diagnostics(&file, 2).diagnostics;
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert_eq!(
        diagnostics[0].code,
        Some(NumberOrString::String("E0101".into()))
    );
    assert!(diagnostics[0].message.contains("missing_after"));
    let transcript = client.shutdown();
    assert!(
        transcript
            .iter()
            .all(|p| p.uri != file || p.version != Some(1) || p.diagnostics.is_empty()),
        "{transcript:?}"
    );
}

#[test]
fn late_diagnostic_is_rejected_before_a_new_bucket_exists() {
    let workspace = Scratch::new();
    let before = MarkedSource::new(BEFORE);
    let after = MarkedSource::new(AFTER);
    let uri = "untitled:late-diagnostics.kgr".parse().unwrap();
    let (old, hold_old) = Gate::new("old diagnostics computed, not yet delivered");
    let (started, runs) = unbounded();
    let mut client = TestLspClient::start(
        &workspace.0,
        &[],
        Hooks {
            diagnostic: Some(Arc::new(move |_| started.send(()).unwrap())),
            publish_diagnostics: Some(Arc::new(move |update| {
                if update.client_version() == Some(1) {
                    assert!(
                        update
                            .items
                            .iter()
                            .any(|item| item.message.contains("missing_before"))
                    );
                    hold_old();
                }
            })),
            ..Hooks::default()
        },
    );
    client.open(&uri, 1, &before.text);
    old.wait();
    client.change(&uri, 2, &after.text);
    assert!(client.definition(&uri, after.caret(0)).is_some());
    // The intermediate revision is ready while the old worker still owns its
    // view. A newer version of the same bytes must replace that pending job.
    client.change(&uri, 3, &after.text);
    client.fence();
    old.release();
    let publication = client.wait_diagnostics(&uri, 3);
    assert!(
        publication
            .diagnostics
            .iter()
            .any(|item| item.message.contains("missing_after"))
    );
    assert!(client.shutdown().iter().all(|p| p.version == Some(3)));
    assert_eq!(runs.try_iter().count(), 2);
}

#[test]
fn stalled_replacement_expires_without_restamping_or_blocking_the_next_edit() {
    let workspace = Scratch::new();
    let before = MarkedSource::new(BEFORE);
    let after = MarkedSource::new(AFTER);
    let file = "untitled:deadline.kgr".parse().unwrap();
    let (held, hold) = Gate::new("replacement blocked before publication");
    let mut client = TestLspClient::start(
        &workspace.0,
        &[],
        Hooks {
            publish_diagnostics: Some(Arc::new(move |update| {
                if update.client_version() == Some(2) {
                    hold();
                }
            })),
            ..Hooks::default()
        },
    );
    client.open(&file, 1, &before.text);
    let old = client.wait_diagnostics(&file, 1);
    assert!(
        old.diagnostics
            .iter()
            .any(|item| item.message.contains("missing_before"))
    );
    client.change(&file, 2, &after.text);
    held.wait();
    let expired = client.wait_publication(|p| p.uri == file && p.version == Some(2));
    assert!(expired.diagnostics.is_empty());
    client.change(&file, 3, &after.text);
    client.fence();
    held.release();
    let current = client.wait_diagnostics(&file, 3);
    assert!(
        current
            .diagnostics
            .iter()
            .any(|item| item.message.contains("missing_after"))
    );
    assert_eq!(client.shutdown(), [old, expired, current]);
}

#[test]
fn withdrawn_module_delta_cannot_publish_but_retained_module_resolves() {
    let workspace = Scratch::new();
    let consumer = MarkedSource::new(GRAPH_CONSUMER);
    let child = MarkedSource::new(GRAPH_CHILD);
    let root = workspace.package("graph", GRAPH_ROOT);
    fs::write(root.join("consumer.kgr"), &consumer.text).unwrap();
    fs::write(root.join("child.kgr"), &child.text).unwrap();
    let root_file = file_uri(&root.join("root.kgr"));
    let consumer_file = file_uri(&root.join("consumer.kgr"));
    let child_file = file_uri(&root.join("child.kgr"));
    let (addition, hold_addition) = Gate::new("obsolete successful addition (#4)");
    let (withdrawal, hold_withdrawal) = Gate::new("withdrawal discovery (#5)");
    let (follow_up, hold_follow_up) = Gate::new("follow-up discovery (#6)");
    let child_probe = RequestId::from("unregistered-child".to_owned());
    let child_probe_ran = Arc::new(AtomicBool::new(false));
    let mut client = TestLspClient::start(
        &workspace.0,
        &[&root],
        Hooks {
            discover: Some(Arc::new(move |_, id| {
                match id {
                    5 => hold_withdrawal(),
                    6 => hold_follow_up(),
                    _ => {}
                }
                Ok(())
            })),
            discovered: Some(Arc::new(move |_, id| {
                if id == 4 {
                    hold_addition();
                }
            })),
            request: Some(Arc::new({
                let child_probe = child_probe.clone();
                let child_probe_ran = child_probe_ran.clone();
                move |id, _| {
                    if id == &child_probe {
                        child_probe_ran.store(true, Ordering::Relaxed);
                    }
                }
            })),
            ..Hooks::default()
        },
    );
    client.open(&root_file, 1, GRAPH_ROOT);
    client.open(&consumer_file, 1, &consumer.text);
    assert!(
        client
            .definition(&consumer_file, consumer.caret(0))
            .is_none()
    );

    client.change(&root_file, 2, GRAPH_WITH_CHILD);
    addition.wait(); // A successful delta exists, but has not been sent yet.
    let pending =
        client.request::<GotoDefinition>(definition_at(&consumer_file, consumer.caret(0)));
    client.change(&root_file, 3, GRAPH_ROOT);
    withdrawal.wait();
    assert_eq!(
        client.response(&pending).unwrap_err().code,
        ErrorCode::ContentModified as i32
    );

    // Keep the other discovery worker occupied. The save's discovery can only
    // start once the worker delivering #4 has actually enqueued that delta.
    client.notify::<DidSaveTextDocument>(DidSaveTextDocumentParams {
        text_document: TextDocumentIdentifier::new(root_file.clone()),
        text: None,
    });
    addition.release();
    follow_up.wait();
    let pending =
        client.request::<GotoDefinition>(definition_at(&consumer_file, consumer.caret(0)));
    client.fence();
    follow_up.release();
    assert_eq!(client.response(&pending).unwrap(), Value::Null);
    withdrawal.release();
    client.request_with_id::<GotoDefinition>(
        child_probe.clone(),
        definition_at(&child_file, child.caret(0)),
    );
    assert_eq!(client.response(&child_probe).unwrap(), Value::Null);
    assert!(
        !child_probe_ran.load(Ordering::Relaxed),
        "the closed child was unexpectedly loaded"
    );

    client.change(&root_file, 4, GRAPH_WITH_CHILD);
    let answer = Location::new(
        child_file.clone(),
        Range::new(Position::new(0, 7), Position::new(0, 13)),
    );
    assert_eq!(
        client.definition(&consumer_file, consumer.caret(0)),
        Some(answer.clone())
    );
    assert_eq!(
        client.definition(&child_file, child.caret(0)),
        Some(answer.clone())
    );
    client.change(&root_file, 5, GRAPH_RECOVERY);
    assert!(
        client
            .definition(&consumer_file, consumer.caret(0))
            .is_none()
    );
    let recovered = client.wait_diagnostics(&root_file, 5);
    let ranges = |code: &str| {
        let code = NumberOrString::String(code.into());
        recovered
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code.as_ref() == Some(&code))
            .map(|diagnostic| diagnostic.range)
            .collect::<Vec<_>>()
    };
    // Recovery withdrew both module edges. Keep these independent errors
    // and the unresolved receiver even though the member name is absent.
    assert_eq!(
        ranges("E0101"),
        [
            Range::new(Position::new(0, 0), Position::new(0, 13)),
            Range::new(Position::new(1, 0), Position::new(1, 10)),
            Range::new(Position::new(4, 4), Position::new(4, 9)),
        ]
    );
    assert_eq!(
        ranges("E0031"),
        [Range::new(Position::new(5, 0), Position::new(5, 1))]
    );
    client.change(&root_file, 6, GRAPH_WITH_CHILD);
    assert_eq!(
        client.definition(&consumer_file, consumer.caret(0)),
        Some(answer)
    );
    client.shutdown();
}

#[test]
fn discovery_failure_is_terminal_even_after_an_independent_root_edit() {
    const FAILURE: &str = "injected failure discovering root A";
    let workspace = Scratch::new();
    let before = MarkedSource::new(BEFORE);
    let after = MarkedSource::new(AFTER);
    let a = workspace.package("a", &before.text);
    let b = workspace.package("b", &before.text);
    let a_file = file_uri(&a.join("root.kgr"));
    let b_file = file_uri(&b.join("root.kgr"));
    let (failing, hold_failure) = Gate::new("root A discovery before returning an error");
    let (checked, initial_b) = unbounded();
    let mut client = TestLspClient::start(
        &workspace.0,
        &[&a, &b],
        Hooks {
            publish_diagnostics: Some(Arc::new(move |update| {
                if matches!(&update.context, ContextKey::Package(_, selection) if selection.family.name() == "b")
                    && update.client_version() == Some(1)
                {
                    checked.send(()).unwrap();
                }
            })),
            discover: Some(Arc::new({
                let a = a.clone();
                move |path, id| {
                    if path == a && id == 4 {
                        hold_failure();
                        return Err(FAILURE.into());
                    }
                    Ok(())
                }
            })),
            ..Hooks::default()
        },
    );
    client.open(&a_file, 1, &before.text);
    client.open(&b_file, 1, &before.text);
    let foo = Range::new(Position::new(0, 3), Position::new(0, 6));
    let bar = Range::new(Position::new(2, 3), Position::new(2, 6));
    assert_eq!(
        client.definition(&a_file, before.caret(0)),
        Some(Location::new(a_file.clone(), foo))
    );
    assert_eq!(
        client.definition(&b_file, before.caret(0)),
        Some(Location::new(b_file.clone(), foo))
    );

    client.wait_diagnostics(&b_file, 1);
    client.change(&a_file, 2, &after.text);
    client.save(&a_file);
    failing.wait();
    client.change(&b_file, 2, &after.text);
    assert_eq!(
        client.definition(&b_file, after.caret(0)),
        Some(Location::new(b_file.clone(), bar))
    );
    let queued = client.request::<GotoDefinition>(definition_at(&a_file, after.caret(0)));
    client.fence();
    failing.release();
    let failure = client.response(&queued).unwrap_err();
    assert_eq!(failure.code, ErrorCode::RequestFailed as i32);
    assert_eq!(failure.message, FAILURE);
    let next = client
        .roundtrip::<GotoDefinition>(definition_at(&a_file, after.caret(0)))
        .unwrap_err();
    assert_eq!(next.code, failure.code);
    assert_eq!(next.message, FAILURE);
    client.shutdown();
    assert_eq!(
        initial_b.try_iter().count(),
        1,
        "root B was already current"
    );
}

#[test]
fn dispatched_definition_cancels_and_another_definition_ignores_blocked_diagnostics() {
    let workspace = Scratch::new();
    let text = MarkedSource::new(AFTER);
    let file = "untitled:lanes.kgr".parse().unwrap();
    let id = RequestId::from("cancel-in-lane-one".to_owned());
    let (diagnostics, hold_diagnostics) = Gate::new("Lane 2 diagnostics");
    let (request, hold_request) = Gate::new("dispatched Lane 1 definition");
    let mut client = TestLspClient::start(
        &workspace.0,
        &[],
        Hooks {
            diagnostic: Some(Arc::new(move |key| {
                if *key == ContextKey::Rootless {
                    hold_diagnostics();
                }
            })),
            request: Some(Arc::new({
                let id = id.clone();
                move |request_id, _| {
                    if request_id == &id {
                        hold_request();
                    }
                }
            })),
            ..Hooks::default()
        },
    );
    client.open(&file, 1, &text.text);
    diagnostics.wait();
    client.request_with_id::<GotoDefinition>(id.clone(), definition_at(&file, text.caret(0)));
    request.wait();
    client.notify::<Cancel>(CancelParams {
        id: NumberOrString::String("cancel-in-lane-one".into()),
    });
    assert_eq!(
        client.response(&id).unwrap_err().code,
        ErrorCode::RequestCanceled as i32
    );
    request.release();

    let bar = Range::new(Position::new(2, 3), Position::new(2, 6));
    assert_eq!(
        client.definition(&file, text.caret(0)),
        Some(Location::new(file.clone(), bar))
    );
    diagnostics.release();
    client.wait_diagnostics(&file, 1);
    client.shutdown();
}
