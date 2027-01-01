//! Check expression movement through actual versioned code-action edits.

use super::{EXTRACT, INLINE};
use crate::{
    main_loop::Hooks,
    tests::{
        harness::{Scratch, TestLspClient, file_uri, folder},
        protocol_actions::{
            actions, apply, find_range,
            refactor::{capabilities, checked, local_edits, open},
        },
        protocol_contexts::{RefreshDeclarations, rules_root},
    },
};
use lsp_server::ErrorCode;
use lsp_types::{
    CodeAction, CodeActionKind, DidChangeWorkspaceFoldersParams, Range, Uri,
    WorkspaceFoldersChangeEvent, notification::DidChangeWorkspaceFolders,
    request::CodeActionResolveRequest,
};
use rstest::rstest;
use std::fs;

const EXPRESSIONS: &str =
    include_str!("../../../../tests/fixtures/lsp/protocol-local-expressions.kgr");
const GUARDS: &str = include_str!("../../../../tests/fixtures/lsp/protocol-local-guards.kgr");
const SHARED: &str = include_str!("../../../../tests/fixtures/lsp/protocol-local-shared.kgr");

fn deferred(
    client: &mut TestLspClient,
    file: &Uri,
    range: Range,
    kind: CodeActionKind,
) -> CodeAction {
    let offers = actions(client, file, range, vec![], kind.clone());
    let [action] = offers
        .try_into()
        .unwrap_or_else(|offers| panic!("{kind:?} at {range:?}: {offers:?}"));
    assert_eq!(
        action.title,
        if kind == EXTRACT {
            "Extract variable"
        } else {
            "Inline variable"
        }
    );
    assert_eq!(action.kind, Some(kind));
    assert!(action.edit.is_none() && action.command.is_none() && action.data.is_some());
    action
}

#[rstest]
#[case::nested_generic("identity(make(n))", "extracted")]
#[case::method_chain("make(n).next().get()", "extracted")]
#[case::method_receiver("make(n).next()", "extracted")]
#[case::struct_literal("Reading { value: identity(n) }", "extracted")]
#[case::raw_string(r#"r"😀$0}\n""#, "extracted")]
#[case::interpolation(r#""value {n}""#, "extracted")]
#[case::compound("make(n).get() + identity(n) * 2i32", "extracted")]
#[case::constructor_and_parameter("crate::identity(extracted1)", "extracted2")]
fn complex_values_round_trip_once_and_recheck(#[case] value: &str, #[case] name: &str) {
    let scratch = Scratch::new();
    let (mut client, file) = open(&scratch, EXPRESSIONS);
    let selection = find_range(EXPRESSIONS, value);
    let extract = deferred(&mut client, &file, selection, EXTRACT);
    let resolved = client
        .roundtrip::<CodeActionResolveRequest>(extract)
        .unwrap();
    let edits = local_edits(resolved, &file, 1);
    let [_, replacement] = edits.as_slice() else {
        panic!("{edits:?}")
    };
    assert_eq!(replacement.range, selection);
    assert_eq!(replacement.new_text, name);
    let edited = apply(EXPRESSIONS, edits);
    let anchor = format!("return {value}");
    let before = EXPRESSIONS.split_once(&anchor).unwrap().0;
    let indent = before.rsplit_once('\n').unwrap().1;
    assert_eq!(
        edited,
        EXPRESSIONS.replace(
            &anchor,
            &format!("val {name} = {value};\n{indent}return {name}")
        )
    );
    client.change(&file, 2, &edited);
    checked(&mut client, &file, 2, &edited);

    let read = find_range(&edited, &format!("return {name}")).end;
    let inline = deferred(&mut client, &file, Range::new(read, read), INLINE);
    let resolved = client
        .roundtrip::<CodeActionResolveRequest>(inline)
        .unwrap();
    let restored = apply(&edited, local_edits(resolved, &file, 2));
    assert_eq!(restored, EXPRESSIONS);
    client.change(&file, 3, &restored);
    checked(&mut client, &file, 3, &restored);
    client.shutdown();
}

#[test]
fn only_extract_may_cross_a_frozen_parameter_before_an_effectful_argument() {
    let scratch = Scratch::new();
    let input = GUARDS.replace("pair(c.take(), c.take())", "pair(n, c.take())");
    let (mut client, file) = open(&scratch, &input);
    let extract = deferred(&mut client, &file, find_range(&input, "c.take()"), EXTRACT);
    let resolved = client
        .roundtrip::<CodeActionResolveRequest>(extract)
        .unwrap();
    let edited = apply(&input, local_edits(resolved, &file, 1));
    assert_eq!(
        edited,
        input.replace(
            "val ordered = pair(n, c.take());",
            "val extracted = c.take();\n    val ordered = pair(n, extracted);",
        )
    );
    client.change(&file, 2, &edited);
    checked(&mut client, &file, 2, &edited);
    let binding = find_range(&edited, "extracted");
    assert!(actions(&mut client, &file, binding, vec![], INLINE).is_empty());
    client.shutdown();
}

#[test]
fn movement_rejects_order_changes_contextual_types_and_non_adjacent_or_repeated_reads() {
    let scratch = Scratch::new();
    let (mut client, file) = open(&scratch, GUARDS);
    for (prefix, value) in [
        ("pair(c.take(), ", "c.take()"),
        ("1i32 / n + ", "c.take()"),
        ("c.value + ", "c.take()"),
        ("enabled && ", "c.take()"),
        ("bag[", "index()"),
        ("bag[index()] += ", "c.take()"),
        ("wide: i64 = identity(", "7"),
        ("narrow: f32 = ", "16777217.0"),
    ] {
        let start = find_range(GUARDS, prefix).end;
        let end = find_range(GUARDS, &format!("{prefix}{value}")).end;
        let offered = actions(&mut client, &file, Range::new(start, end), vec![], EXTRACT);
        assert!(offered.is_empty(), "{prefix}{value}: {offered:?}");
    }
    for binding in [
        "annotated",
        "duplicate",
        "delayed",
        "reordered",
        "conditional",
        "contextual",
    ] {
        let offered = actions(
            &mut client,
            &file,
            find_range(GUARDS, binding),
            vec![],
            INLINE,
        );
        assert!(offered.is_empty(), "{binding}: {offered:?}");
    }
    // The same effectful call is movable when it is first and runs exactly once.
    let single = GUARDS.replace("duplicate + duplicate", "duplicate + 1i32");
    client.change(&file, 2, &single);
    checked(&mut client, &file, 2, &single);
    let binding = find_range(&single, "duplicate");
    let inline = deferred(&mut client, &file, binding, INLINE);
    client.change(&file, 3, &single);
    let stale = client
        .roundtrip::<CodeActionResolveRequest>(inline)
        .unwrap_err();
    assert_eq!(stale.code, ErrorCode::RequestFailed as i32);
    assert!(stale.message.contains("stale"), "{stale:?}");
    let fresh = deferred(&mut client, &file, binding, INLINE);
    let resolved = client.roundtrip::<CodeActionResolveRequest>(fresh).unwrap();
    let edited = apply(&single, local_edits(resolved, &file, 3));
    assert_eq!(
        edited,
        single.replace(
            "val duplicate = c.take();\n    val both = duplicate + 1i32;",
            "val both = c.take() + 1i32;",
        )
    );
    client.change(&file, 4, &edited);
    checked(&mut client, &file, 4, &edited);
    client.shutdown();
}

#[test]
fn expression_and_destination_targets_must_agree_and_owner_loss_invalidates_both_actions() {
    let scratch = Scratch::new();
    let path = scratch.0.join("rules.kgr");
    fs::write(&path, SHARED).unwrap();
    let file = file_uri(&path);
    let backend = include_str!("../../../../tests/fixtures/lsp/context-lib-before.kgr");
    let a = rules_root(&scratch, "a", backend);
    let b = rules_root(&scratch, "b", backend);
    let mut client = TestLspClient::start_with_capabilities(
        &scratch.0,
        &[&a, &b],
        Hooks::default(),
        capabilities(true, true),
    );
    client.roundtrip::<RefreshDeclarations>(()).unwrap();
    client.open(&file, 7, SHARED);
    // Only answer's physical target differs: first inside the value, then
    // in an untouched sibling of an otherwise identical scalar destination.
    let disputed = [
        (EXTRACT, "answer() + 1i32"),
        (INLINE, "disputed_value"),
        (EXTRACT, "n * n"),
        (INLINE, "subtotal"),
    ];
    for (kind, needle) in &disputed {
        let offered = actions(
            &mut client,
            &file,
            find_range(SHARED, needle),
            vec![],
            kind.clone(),
        );
        assert!(offered.is_empty(), "{needle}: {offered:?}");
    }
    let agreed = [(EXTRACT, "\"same\""), (INLINE, "shared_value")].map(|(kind, needle)| {
        let action = deferred(&mut client, &file, find_range(SHARED, needle), kind);
        let resolved = client
            .roundtrip::<CodeActionResolveRequest>(action.clone())
            .unwrap();
        local_edits(resolved, &file, 7);
        action
    });
    client.notify::<DidChangeWorkspaceFolders>(DidChangeWorkspaceFoldersParams {
        event: WorkspaceFoldersChangeEvent {
            added: vec![],
            removed: vec![folder(&b)],
        },
    });
    for action in agreed {
        let stale = client
            .roundtrip::<CodeActionResolveRequest>(action)
            .unwrap_err();
        assert_eq!(stale.code, ErrorCode::RequestFailed as i32);
        assert!(stale.message.contains("stale"), "{stale:?}");
    }
    for (kind, needle) in disputed {
        let action = deferred(&mut client, &file, find_range(SHARED, needle), kind);
        let resolved = client
            .roundtrip::<CodeActionResolveRequest>(action)
            .unwrap();
        local_edits(resolved, &file, 7);
    }
    client.shutdown();
}
