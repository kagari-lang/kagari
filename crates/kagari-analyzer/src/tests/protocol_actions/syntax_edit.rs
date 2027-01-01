//! Exercise the custom wire contract through the real syntax worker and reply registry.

use super::{apply, find_range};
use crate::{
    main_loop::Hooks,
    tests::harness::{Gate, Scratch, TestLspClient, file_uri},
};
use lsp_server::{ErrorCode, RequestId};
use lsp_types::{Position, Range, Uri, request::Request};
use serde_json::{Value, from_value, json};
use std::{sync::Arc, thread};

const SOURCE: &str = include_str!("../../../tests/fixtures/lsp/syntax-edit.kgr");

enum JoinLines {}

impl Request for JoinLines {
    type Params = Value;
    type Result = Value;
    const METHOD: &'static str = "kagari/joinLines";
}

enum MoveItem {}

impl Request for MoveItem {
    type Params = Value;
    type Result = Value;
    const METHOD: &'static str = "kagari/moveItem";
}

fn params(file: &Uri, version: i32, range: Range) -> Value {
    json!({"textDocument": {"uri": file, "version": version}, "range": range})
}

fn applied(text: &str, request: &Value, reply: Value) -> (String, Range) {
    assert_eq!(reply["textDocument"], request["textDocument"]);
    let result = apply(text, from_value(reply["edits"].clone()).unwrap());
    let selection = from_value(reply["selection"].clone()).unwrap();
    (result, selection)
}

#[test]
fn both_requests_use_only_syntax_and_return_post_edit_utf16_on_crlf() {
    let scratch = Scratch::new();
    let root = scratch.package("syntax", SOURCE);
    let file = file_uri(&root.join("root.kgr"));
    let (gate, hold) = Gate::new("discovery before syntax editing");
    let mut client = TestLspClient::start(
        &scratch.0,
        &[&root],
        Hooks {
            discovered: Some(Arc::new(move |_, id| {
                if id == 1 {
                    hold();
                }
            })),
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
    gate.wait();
    let capabilities = client.capabilities.experimental.as_ref().unwrap();
    assert_eq!(capabilities["kagari"]["joinLines"], true);
    assert_eq!(capabilities["kagari"]["moveItem"], true);
    let source = SOURCE.replace('\n', "\r\n");
    client.open(&file, 7, &source);
    let point = find_range(&source, "val label").start;
    let join = params(&file, 7, Range::new(point, point));
    let reply = client.roundtrip::<JoinLines>(join.clone()).unwrap();
    let (joined, caret) = applied(&source, &join, reply);
    assert_eq!(joined, source.replace(";\r\n    (1,)", "; (1,)"));
    let expected = find_range(&joined, "(1,)").start;
    assert_eq!(caret, Range::new(expected, expected));
    client.change(&file, 8, &joined);
    let mut down = params(&file, 8, find_range(&joined, "First 🦀"));
    down["direction"] = json!("down");
    let reply = client.roundtrip::<MoveItem>(down.clone()).unwrap();
    let (moved, selection) = applied(&joined, &down, reply);
    assert!(moved.starts_with("//! Module notes.\r\n\r\nstruct Marker;\r\n\r\n/// First 🦀."));
    assert_eq!(selection, find_range(&moved, "First 🦀"));
    client.change(&file, 9, &moved);
    let mut up = params(&file, 9, selection);
    up["direction"] = json!("up");
    let reply = client.roundtrip::<MoveItem>(up.clone()).unwrap();
    let (restored, selection) = applied(&moved, &up, reply);
    assert_eq!(restored, joined);
    assert_eq!(selection, find_range(&restored, "First 🦀"));

    // Exercise a distant selection while the workspace is still unavailable.
    let mut large = String::new();
    for i in 0..4096 {
        large.push_str(&format!("fn helper{i}() -> i32 {{\n    {i}\n}}\n"));
    }
    large.push_str(SOURCE);
    client.change(&file, 10, &large);
    let join = params(&file, 10, find_range(&large, "val label"));
    let reply = client.roundtrip::<JoinLines>(join.clone()).unwrap();
    assert_eq!(reply["edits"][0]["newText"], " ");
    assert_eq!(
        applied(&large, &join, reply).0,
        large.replace(";\n    (1,)", "; (1,)")
    );
    let mut movement = params(&file, 10, find_range(&large, "fn one"));
    movement["direction"] = json!("down");
    let reply = client.roundtrip::<MoveItem>(movement.clone()).unwrap();
    assert!(
        reply["edits"][0]["newText"]
            .as_str()
            .unwrap()
            .starts_with("    fn two")
    );
    let (moved, selection) = applied(&large, &movement, reply);
    assert_eq!(selection, find_range(&moved, "fn one"));
    gate.release();
    client.shutdown();
}

#[test]
fn only_exact_open_version_uri_and_valid_ranges_are_admitted() {
    let scratch = Scratch::new();
    let root = scratch.package("syntax", SOURCE);
    let file = file_uri(&root.join("root.kgr"));
    let mut client = TestLspClient::start(&scratch.0, &[&root], Hooks::default());
    client.open(&file, 5, SOURCE);
    let mut request = params(&file, 5, find_range(SOURCE, "fn one"));
    for direction in [Value::Null, json!("sideways")] {
        request["direction"] = direction;
        let error = client.roundtrip::<MoveItem>(request.clone()).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidParams as i32);
    }
    request.as_object_mut().unwrap().remove("direction");
    assert_eq!(
        client
            .roundtrip::<MoveItem>(request.clone())
            .unwrap_err()
            .code,
        ErrorCode::InvalidParams as i32
    );
    request["direction"] = json!("down");
    assert!(
        !client
            .roundtrip::<MoveItem>(request.clone())
            .unwrap()
            .is_null()
    );
    assert!(
        !client
            .roundtrip::<JoinLines>(request.clone())
            .unwrap()
            .is_null()
    );
    let mut missing = request.clone();
    missing["textDocument"]
        .as_object_mut()
        .unwrap()
        .remove("version");
    assert_eq!(
        client.roundtrip::<JoinLines>(missing).unwrap_err().code,
        ErrorCode::InvalidParams as i32
    );
    let mut wrong = request.clone();
    wrong["textDocument"]["version"] = json!(4);
    let mut alias = request.clone();
    alias["textDocument"]["uri"] = json!(file.as_str().replace("root.kgr", "%72oot.kgr"));
    let mut reversed = request.clone();
    let valid = find_range(SOURCE, "fn one");
    reversed["range"] = json!(Range::new(valid.end, valid.start));
    let mut invalid = request.clone();
    let crab = find_range(SOURCE, "🦀").start;
    let middle = Position::new(crab.line, crab.character + 1);
    invalid["range"] = json!(Range::new(middle, middle));
    for rejected in [wrong, alias, reversed, invalid] {
        assert_eq!(
            client.roundtrip::<JoinLines>(rejected.clone()).unwrap(),
            Value::Null
        );
        assert_eq!(client.roundtrip::<MoveItem>(rejected).unwrap(), Value::Null);
    }
    client.close(&file);
    assert_eq!(
        client.roundtrip::<JoinLines>(request.clone()).unwrap(),
        Value::Null
    );
    assert_eq!(client.roundtrip::<MoveItem>(request).unwrap(), Value::Null);
    client.shutdown();
}

#[test]
fn held_edits_expire_on_identical_version_advances_and_same_version_reopen() {
    let scratch = Scratch::new();
    let file = "untitled:syntax.kgr".parse().unwrap();
    let (advance, hold_join) = Gate::new("held join");
    let (reopen, hold_move) = Gate::new("held move");
    let mut client = TestLspClient::start(
        &scratch.0,
        &[],
        Hooks {
            request: Some(Arc::new(move |id, _| {
                if *id == RequestId::from(101) {
                    hold_join();
                }
                if *id == RequestId::from(102) {
                    hold_move();
                }
            })),
            ..Hooks::default()
        },
    );
    client.open(&file, 1, SOURCE);
    let range = find_range(SOURCE, "fn one");
    let join = RequestId::from(101);
    client.request_with_id::<JoinLines>(join.clone(), params(&file, 1, range));
    advance.wait();
    client.change(&file, 2, SOURCE);
    client.fence();
    advance.release();
    assert_eq!(
        client.response(&join).unwrap_err().code,
        ErrorCode::ContentModified as i32
    );
    let mut request = params(&file, 2, range);
    request["direction"] = json!("down");
    let movement = RequestId::from(102);
    client.request_with_id::<MoveItem>(movement.clone(), request.clone());
    reopen.wait();
    client.close(&file);
    client.open(&file, 2, SOURCE);
    client.fence();
    reopen.release();
    assert_eq!(
        client.response(&movement).unwrap_err().code,
        ErrorCode::ContentModified as i32
    );
    assert!(!client.roundtrip::<MoveItem>(request).unwrap().is_null());
    client.shutdown();
}
