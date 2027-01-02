//! Replay and apply the three checked rewrite assists over the in-memory LSP.

use super::{
    Hooks, Scratch, TestLspClient, actions, apply, diagnostic, file_uri, find_range,
    refactor::{capabilities, checked, local_edits, open},
};
use crate::tests::{
    harness::{Gate, folder},
    protocol_contexts::{RefreshDeclarations, rules_root},
};
use lsp_server::{ErrorCode, RequestId};
use lsp_types::{
    CodeAction, CodeActionKind, DidChangeWorkspaceFoldersParams, Location, Range, Uri,
    WorkspaceFoldersChangeEvent, notification::DidChangeWorkspaceFolders,
    request::CodeActionResolveRequest,
};
use rstest::rstest;
use std::{fs, sync::Arc};

const INPUT: &str = include_str!("../../../tests/fixtures/lsp/protocol-rewrite.kgr");
const GUARDS: &str = include_str!("../../../tests/fixtures/lsp/protocol-rewrite-guards.kgr");
const SHARED: &str = include_str!("../../../tests/fixtures/lsp/protocol-rewrite-shared.kgr");
const BACKEND: &str = include_str!("../../../tests/fixtures/lsp/protocol-rewrite-backend.kgr");
const REWRITE: CodeActionKind = CodeActionKind::REFACTOR_REWRITE;
const GENERATE: &str = "Generate impl";
const INVERT: &str = "Invert if";
const CONVERT: &str = "Convert if val to match";
const SITES: [(&str, &str); 3] = [
    ("Cache", GENERATE),
    ("if left", INVERT),
    ("if val", CONVERT),
];

fn caret(text: &str, needle: &str) -> Range {
    let start = find_range(text, needle).start;
    Range::new(start, start)
}

fn offer(client: &mut TestLspClient, file: &Uri, site: Range, title: &str) -> CodeAction {
    let menu = actions(client, file, site, vec![], REWRITE);
    let [action] = menu
        .try_into()
        .unwrap_or_else(|menu| panic!("expected {title} at {site:?}: {menu:?}"));
    assert_eq!(action.title, title);
    assert_eq!(action.kind, Some(REWRITE));
    assert_eq!(action.is_preferred, Some(false));
    assert!(action.command.is_none() && action.disabled.is_none());
    action
}

fn resolve(client: &mut TestLspClient, action: CodeAction) -> CodeAction {
    assert!(action.edit.is_none() && action.data.is_some());
    let resolved = client
        .roundtrip::<CodeActionResolveRequest>(action.clone())
        .unwrap();
    assert!(resolved.edit.is_some());
    assert_eq!(
        resolved,
        CodeAction {
            edit: resolved.edit.clone(),
            ..action
        }
    );
    resolved
}

fn rejected(client: &mut TestLspClient, action: CodeAction) {
    let error = client
        .roundtrip::<CodeActionResolveRequest>(action)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::RequestFailed as i32, "{error:?}");
}

fn rewrite(
    client: &mut TestLspClient,
    file: &Uri,
    text: &str,
    needle: &str,
    title: &str,
) -> String {
    let action = offer(client, file, caret(text, needle), title);
    let resolved = resolve(client, action);
    let edited = apply(text, local_edits(resolved, file, 1));
    assert_ne!(edited, text);
    client.change(file, 2, &edited);
    checked(client, file, 2, &edited);
    edited
}

#[rstest]
#[case::bounded_struct("Cache", "impl<T: Key, U> Cache<T, U> where U: Key")]
#[case::value_struct("Count", "impl Count")]
#[case::enumeration("Mode", "impl Mode")]
fn generate_places_one_empty_impl_after_its_type(#[case] name: &str, #[case] header: &str) {
    let scratch = Scratch::new();
    let (mut client, file) = open(&scratch, INPUT);
    let edited = rewrite(&mut client, &file, INPUT, name, GENERATE);
    let start = INPUT.find(name).unwrap();
    let end = start + INPUT[start..].find("\n}").unwrap() + 2;
    let (before, after) = INPUT.split_at(end);
    let inserted = edited
        .strip_prefix(before)
        .unwrap()
        .strip_suffix(after)
        .unwrap();
    assert_eq!(inserted, format!("\n\n{header} {{\n}}"));
    let repeated = actions(&mut client, &file, caret(&edited, name), vec![], REWRITE);
    assert!(repeated.is_empty(), "{repeated:?}");
    client.shutdown();
}

#[rstest]
#[case::less("<", ">=")]
#[case::less_equal("<=", ">")]
#[case::greater(">", "<=")]
#[case::greater_equal(">=", "<")]
fn invert_complements_integer_order_and_swaps_both_blocks(#[case] op: &str, #[case] inverse: &str) {
    let scratch = Scratch::new();
    let input = INPUT.replace("left < right", &format!("left {op} right"));
    let (mut client, file) = open(&scratch, &input);
    let edited = rewrite(&mut client, &file, &input, "if left", INVERT);
    assert_eq!(
        edited,
        INPUT.replace(
            "if left < right {\n        left\n    } else {\n        right",
            &format!("if left {inverse} right {{\n        right\n    }} else {{\n        left"),
        )
    );
    client.shutdown();
}

#[rstest]
#[case::nan("x < y", "1i32", "2i32")]
#[case::partial_ord_none("a >= b", "3i32", "4i32")]
fn unordered_comparisons_negate_the_original_result(
    #[case] comparison: &str,
    #[case] yes: &str,
    #[case] no: &str,
) {
    let scratch = Scratch::new();
    let (mut client, file) = open(&scratch, GUARDS);
    let edited = rewrite(
        &mut client,
        &file,
        GUARDS,
        &format!("if {comparison}"),
        INVERT,
    );
    assert_eq!(
        edited,
        GUARDS.replace(
            &format!("if {comparison} {{\n        {yes}\n    }} else {{\n        {no}"),
            &format!("if !({comparison}) {{\n        {no}\n    }} else {{\n        {yes}"),
        )
    );
    client.shutdown();
}

#[test]
fn conversion_evaluates_the_call_once_and_keeps_shadowing_local_to_the_success_arm() {
    let scratch = Scratch::new();
    let (mut client, file) = open(&scratch, INPUT);
    let edited = rewrite(&mut client, &file, INPUT, "if val", CONVERT);
    // Each original block is copied verbatim; only the arm headers are generated.
    let yes = "{\n        item + 1i32\n    }";
    let no = "{\n        item\n    }";
    assert_eq!(
        edited,
        INPUT.replace(
            &format!("if val Some(item) = read(input) {yes} else {no}"),
            &format!(
                "match read(input) {{\n        Some(item) => {yes},\n        _ => {no},\n    }}"
            ),
        )
    );
    let pattern = Range::new(
        find_range(&edited, "Some(").end,
        find_range(&edited, "Some(item").end,
    );
    for (usage, declaration) in [("item +", pattern), ("item\n", find_range(&edited, "item"))] {
        assert_eq!(
            client.definition(&file, find_range(&edited, usage).start),
            Some(Location::new(file.clone(), declaration))
        );
    }
    client.shutdown();
}

#[test]
fn swapping_branches_would_lose_the_callable_conversion_supplied_by_the_then_branch() {
    let scratch = Scratch::new();
    let (mut client, file) = open(&scratch, GUARDS);
    let menu = actions(
        &mut client,
        &file,
        caret(GUARDS, "if pick"),
        vec![],
        REWRITE,
    );
    assert!(menu.is_empty(), "{menu:?}");

    // The fn-typed first branch can adapt F, but F cannot accept a function value.
    let swapped = GUARDS.replace(
        "if pick {\n        callback\n    } else {\n        object",
        "if !pick {\n        object\n    } else {\n        callback",
    );
    client.change(&file, 2, &swapped);
    let mismatch = diagnostic(&mut client, &file, 2, "E0309");
    assert_eq!(
        mismatch.range.start,
        find_range(&swapped, "callback\n").start
    );
    client.shutdown();
}

#[test]
fn incomplete_alternative_and_external_sites_have_no_rewrite() {
    let scratch = Scratch::new();
    let (mut client, file) = open(&scratch, GUARDS);
    for needle in [
        "Handle",
        "External",
        "Existing",
        "if flag",
        "if next",
        "if val Some(first)",
        "if val Some(second)",
        "if val Some(0)",
    ] {
        let menu = actions(&mut client, &file, caret(GUARDS, needle), vec![], REWRITE);
        assert!(menu.is_empty(), "{needle}: {menu:?}");
    }
    // Guards belong to match arms, not binding conditions. Do not rewrite recovery syntax.
    let broken = INPUT.replace("Some(item) =", "Some(item) if item > 0 =");
    client.change(&file, 2, &broken);
    assert!(
        actions(
            &mut client,
            &file,
            caret(&broken, "if val"),
            vec![],
            REWRITE
        )
        .is_empty()
    );
    client.shutdown();
}

#[test]
fn rewrites_require_open_versioned_edits_but_support_eager_clients() {
    let scratch = Scratch::new();
    let root = scratch.package("rewrite", INPUT);
    let file = file_uri(&root.join("root.kgr"));
    for versioned in [false, true] {
        let mut client = TestLspClient::start_with_capabilities(
            &scratch.0,
            &[&root],
            Hooks::default(),
            capabilities(versioned, false),
        );
        client.open(&file, 9, INPUT);
        if versioned {
            for (needle, title) in SITES {
                let action = offer(&mut client, &file, caret(INPUT, needle), title);
                assert!(action.data.is_none());
                assert_ne!(apply(INPUT, local_edits(action, &file, 9)), INPUT);
            }
            client.close(&file);
        }
        for (needle, _) in SITES {
            assert!(
                actions(&mut client, &file, caret(INPUT, needle), vec![], REWRITE).is_empty(),
                "{needle}"
            );
        }
        client.shutdown();
    }
}

#[test]
fn replay_binds_the_selector_not_just_the_rewrite_kind_and_expires_on_same_text_versions() {
    let scratch = Scratch::new();
    let (mut client, file) = open(&scratch, INPUT);
    let offers =
        SITES.map(|(needle, title)| offer(&mut client, &file, caret(INPUT, needle), title));
    for (index, action) in offers.iter().enumerate() {
        let resolved = resolve(&mut client, action.clone());
        // The caret and a header selection yield the same edit, not interchangeable selectors.
        let (needle, title) = SITES[index];
        let selected = offer(&mut client, &file, find_range(INPUT, needle), title);
        assert_eq!(resolve(&mut client, selected.clone()).edit, resolved.edit);
        let mut moved = action.clone();
        moved.data.as_mut().unwrap()["selector"] = selected.data.unwrap()["selector"].clone();
        rejected(&mut client, moved);

        let mut injected = action.clone();
        injected.edit = resolved.edit;
        rejected(&mut client, injected);
        let mut redirected = action.clone();
        let other = &offers[(index + 1) % offers.len()];
        redirected.title.clone_from(&other.title);
        redirected.data.as_mut().unwrap()["selector"] =
            other.data.as_ref().unwrap()["selector"].clone();
        rejected(&mut client, redirected);
    }
    client.change(&file, 2, INPUT);
    for action in offers {
        rejected(&mut client, action);
    }
    let current = SITES.map(|(needle, title)| {
        let fresh = offer(&mut client, &file, caret(INPUT, needle), title);
        local_edits(resolve(&mut client, fresh.clone()), &file, 2);
        fresh
    });
    client.close(&file);
    client.open(&file, 2, INPUT);
    for action in current {
        rejected(&mut client, action);
    }
    client.shutdown();
}

#[test]
fn different_physical_providers_block_identical_rewrites_and_owner_loss_expires_replay() {
    let scratch = Scratch::new();
    let path = scratch.0.join("rules.kgr");
    fs::write(&path, SHARED).unwrap();
    let file = file_uri(&path);
    let a = rules_root(&scratch, "a", BACKEND);
    let b = rules_root(&scratch, "b", BACKEND);
    // Keep the owning declarations identical. Each relative backend path
    // still selects a different physical provider with the same package ID.
    fs::copy(a.join("Kagari.toml"), b.join("Kagari.toml")).unwrap();
    let (gate, hold) = Gate::new("rewrite resolved before owner removal");
    let id = RequestId::from(9001);
    let watch = id.clone();
    let mut client = TestLspClient::start_with_capabilities(
        &scratch.0,
        &[&a, &b],
        Hooks {
            request: Some(Arc::new(move |id, _| {
                if *id == watch {
                    hold();
                }
            })),
            ..Hooks::default()
        },
        capabilities(true, true),
    );
    client.roundtrip::<RefreshDeclarations>(()).unwrap();
    client.open(&file, 1, SHARED);
    checked(&mut client, &file, 1, SHARED);
    let disputed = [
        ("Store", GENERATE),
        ("if backend", INVERT),
        ("if val", CONVERT),
    ];
    for (needle, _) in disputed {
        let menu = actions(&mut client, &file, caret(SHARED, needle), vec![], REWRITE);
        assert!(menu.is_empty(), "{needle}: {menu:?}");
    }
    let stable = offer(&mut client, &file, caret(SHARED, "if flag"), INVERT);
    local_edits(resolve(&mut client, stable.clone()), &file, 1);
    client.request_with_id::<CodeActionResolveRequest>(id.clone(), stable.clone());
    gate.wait();
    client.notify::<DidChangeWorkspaceFolders>(DidChangeWorkspaceFoldersParams {
        event: WorkspaceFoldersChangeEvent {
            added: vec![],
            removed: vec![folder(&b)],
        },
    });
    client.fence();
    gate.release();
    assert_eq!(
        client.response(&id).unwrap_err().code,
        ErrorCode::ContentModified as i32
    );
    rejected(&mut client, stable);
    let mut current = SHARED.to_owned();
    let mut version = 1;
    for (needle, title) in disputed {
        let fresh = offer(&mut client, &file, caret(&current, needle), title);
        let resolved = resolve(&mut client, fresh);
        let edited = apply(&current, local_edits(resolved, &file, version));
        assert_ne!(edited, current);
        version += 1;
        client.change(&file, version, &edited);
        checked(&mut client, &file, version, &edited);
        current = edited;
    }
    client.shutdown();
}
