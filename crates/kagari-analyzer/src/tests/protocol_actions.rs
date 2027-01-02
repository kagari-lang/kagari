//! Apply code action and auto-import completion edits through the running LSP.

mod completion;
mod extract;
mod on_type_formatting;
mod refactor;
mod rewrite;
mod syntax_edit;

use super::harness::{Scratch, TestLspClient, file_uri};
use crate::{language::offset, main_loop::Hooks, protocol::local_file_path};
use kagari_base::identity::ModuleIdentity;
use kagari_hir::host_declarations::Evidence;
use kagari_source::{
    declaration_tree::{DEFAULT_DIRECTORY, load, publish},
    line_index::PositionEncoding,
    source::SourceFile,
};
use lsp_server::ErrorCode;
use lsp_types::{
    CodeAction, CodeActionContext, CodeActionKind, CodeActionOrCommand, CodeActionParams,
    Diagnostic, DocumentChanges, Location, MessageType, NumberOrString, OneOf, Position, Range,
    TextDocumentIdentifier, TextEdit, Uri,
    request::{CodeActionRequest, CodeActionResolveRequest},
};
use serde_json::{from_value, json};
use std::{fs, slice};

const ARGUMENTS: &str = include_str!("../../tests/fixtures/lsp/actions-arguments.kgr");
const SPEND: &str = include_str!("../../tests/fixtures/lsp/actions-spend.kgr");
const API: &str = include_str!("../../tests/fixtures/lsp/actions-api.kgr");
const COMPLETION: &str = include_str!("../../tests/fixtures/lsp/actions-completion.kgr");

const TRAIT: &str = include_str!("../../tests/fixtures/lsp/actions-trait.kgr");
const ORGANIZE: &str = include_str!("../../tests/fixtures/lsp/actions-organize.kgr");

#[test]
fn code_actions_apply_import_trait_lint_and_organization_edits() {
    let scratch = Scratch::new();
    let root = scratch.package("actions", COMPLETION);
    fs::write(root.join("api.kgr"), API).unwrap();
    let file = file_uri(&root.join("root.kgr"));
    let api = file_uri(&root.join("api.kgr"));
    let capabilities = from_value(json!({
        "textDocument": { "codeAction": { "resolveSupport": { "properties": ["edit"] }, "dataSupport": true } }
    })).unwrap();
    let mut client = TestLspClient::start_with_capabilities(
        &scratch.0,
        &[&root],
        Hooks::default(),
        capabilities,
    );
    let unresolved = COMPLETION.replace("hel()", "helper()");
    client.open(&file, 1, &unresolved);
    let unknown = diagnostic(&mut client, &file, 1, "E0101");
    let action = quickfix(&mut client, &file, unknown, "Import crate::api::helper");
    assert!(action.edit.is_none() && action.data.is_some());
    let imported = resolve_and_apply(&mut client, &file, &unresolved, action.clone());
    assert_eq!(
        imported,
        unresolved.replacen("mod api;", "use crate::api::helper;\nmod api;", 1)
    );
    client.change(&file, 2, &imported);
    assert_eq!(
        client.definition(&file, find_range(&imported, "helper()").start),
        Some(Location::new(api, find_range(API, "helper")))
    );
    assert!(
        client
            .roundtrip::<CodeActionResolveRequest>(action)
            .unwrap_err()
            .message
            .contains("current document")
    );

    let hidden = COMPLETION.replace("hel()", "hidden()");
    client.change(&file, 3, &hidden);
    let missing = diagnostic(&mut client, &file, 3, "E0101");
    assert!(
        actions(
            &mut client,
            &file,
            missing.range,
            vec![missing],
            CodeActionKind::QUICKFIX
        )
        .is_empty()
    );

    client.change(&file, 4, TRAIT);
    let missing = client.wait_diagnostics(&file, 4).diagnostics;
    // Even when both members produce the same aggregate edit, the issued
    // actions must replay their own selected diagnostic.
    let constants = missing
        .iter()
        .filter(|d| code_of(d, "E0209"))
        .map(|d| {
            quickfix(
                &mut client,
                &file,
                d.clone(),
                "Implement missing Reader members",
            )
        })
        .collect::<Vec<_>>();
    let [first, second] = constants.as_slice() else {
        panic!("{missing:?}")
    };
    assert_ne!(first.data, second.data);
    let range = missing.iter().find(|d| code_of(d, "E0228")).unwrap().range;
    let mut offered = actions(&mut client, &file, range, missing, CodeActionKind::QUICKFIX);
    assert_eq!(offered.len(), 1, "{offered:?}");
    let action = offered.pop().unwrap();
    assert_eq!(action.title, "Implement missing Reader members");
    assert_eq!(action.is_preferred, None);
    let implemented = resolve_and_apply(&mut client, &file, TRAIT, action);
    for single in constants {
        assert_eq!(
            resolve_and_apply(&mut client, &file, TRAIT, single),
            implemented
        );
    }
    assert!(
        implemented.contains("type Item = ();\n    fn read(self, value: i32) -> i32 { todo() }"),
        "{implemented}"
    );
    assert!(implemented.contains("const LIMIT: i32 = 0;"));
    assert!(implemented.contains("const ENABLED: bool = false;"));
    client.change(&file, 5, &implemented);
    // Choose the user's original function; generated parameter names still encode the contract.
    let lint_position = find_range(&implemented, "value: i32) {}").start;
    let publication = client.wait_diagnostics(&file, 5);
    assert!(
        publication
            .diagnostics
            .iter()
            .all(|diagnostic| diagnostic.source.as_deref() == Some("kagari-lint")),
        "{publication:?}"
    );
    let lint = publication
        .diagnostics
        .into_iter()
        .find(|item| item.range.start == lint_position && code_of(item, "unused_parameter"))
        .unwrap();
    let rename = quickfix(
        &mut client,
        &file,
        lint.clone(),
        "Rename `value` to `_value`",
    );
    assert_eq!(
        resolve_and_apply(&mut client, &file, &implemented, rename),
        implemented.replace("noisy(value:", "noisy(_value:")
    );
    let action = quickfix(&mut client, &file, lint, "Allow unused_parameter in noisy");
    let suppressed = resolve_and_apply(&mut client, &file, &implemented, action);
    assert_eq!(
        suppressed,
        implemented.replacen("fn noisy", "#[allow(unused_parameter)]\nfn noisy", 1)
    );

    client.change(&file, 6, &suppressed);
    let publication = client.wait_diagnostics(&file, 6);
    let suppressed_position = find_range(&suppressed, "value: i32) {}").start;
    assert!(
        publication
            .diagnostics
            .iter()
            .all(|diagnostic| diagnostic.range.start != suppressed_position)
    );

    client.change(&file, 7, ORGANIZE);
    let action = actions(
        &mut client,
        &file,
        Range::default(),
        Vec::new(),
        CodeActionKind::SOURCE_ORGANIZE_IMPORTS,
    )
    .into_iter()
    .next()
    .expect("organize imports");
    let organized = resolve_and_apply(&mut client, &file, ORGANIZE, action);
    assert_eq!(
        organized,
        ORGANIZE.replace(
            "use crate::api::zebra;\n\nuse crate::api::alpha;\n\nuse crate::api::zebra;",
            "use crate::api::alpha;\n\nuse crate::api::zebra;"
        )
    );
    client.shutdown();
}

#[test]
fn binding_repairs_recheck_real_diagnostics_and_preserve_initializers_and_writes() {
    const INPUT: &str = include_str!("../../tests/fixtures/lsp/actions-bindings.kgr");
    let scratch = Scratch::new();
    let root = scratch.package("actions", INPUT);
    let file = file_uri(&root.join("root.kgr"));
    let capabilities = from_value(json!({
        "textDocument": {"codeAction": {"resolveSupport": {"properties":["edit"]}, "dataSupport":true}}
    })).unwrap();
    let mut client = TestLspClient::start_with_capabilities(
        &scratch.0,
        &[&root],
        Hooks::default(),
        capabilities,
    );
    let broken = INPUT.replacen("var /* count */", "val /* count */", 1);
    client.open(&file, 1, &broken);
    let error = diagnostic(&mut client, &file, 1, "E0217");
    let fix = quickfix(
        &mut client,
        &file,
        error,
        "Change `val` to `var` for `current`",
    );
    let writable = resolve_and_apply(&mut client, &file, &broken, fix.clone());
    assert_eq!(writable, INPUT);
    client.change(&file, 2, &writable);
    assert!(client.roundtrip::<CodeActionResolveRequest>(fix).is_err());
    let diagnostics = client.wait_diagnostics(&file, 2).diagnostics;
    let lint = diagnostics
        .iter()
        .find(|item| code_of(item, "unused_binding"))
        .unwrap();
    let fix = quickfix(
        &mut client,
        &file,
        lint.clone(),
        "Rename `pending` to `_pending`",
    );
    // A large selection must not copy every diagnostic into each resolve payload.
    let selection = Range::new(
        Position::default(),
        find_range(INPUT, "current += step;").end,
    );
    let all = actions(
        &mut client,
        &file,
        selection,
        diagnostics,
        CodeActionKind::QUICKFIX,
    );
    assert!(all.iter().any(|action| action.title.contains("`step`")));
    assert!(all.contains(&fix));
    let renamed = resolve_and_apply(&mut client, &file, &writable, fix);
    assert_eq!(renamed, INPUT.replace("pending", "_pending"));
    client.change(&file, 3, &renamed);
    let lint = diagnostic(&mut client, &file, 3, "unnecessary_var");
    let fix = quickfix(&mut client, &file, lint, "Change `var` to `val` for `step`");
    let immutable = resolve_and_apply(&mut client, &file, &renamed, fix);
    assert_eq!(immutable, renamed.replace("var step", "val step"));
    client.change(&file, 4, &immutable);
    let result = client.wait_publication(|p| p.uri == file && p.version == Some(4));
    assert!(result.diagnostics.is_empty(), "{result:?}");
}

#[test]
fn annotation_rewrites_use_the_selected_binding_and_current_document_version() {
    const INPUT: &str = include_str!("../../tests/fixtures/lsp/annotation-locals.kgr");
    let scratch = Scratch::new();
    let root = scratch.package("annotations", INPUT);
    let file = file_uri(&root.join("root.kgr"));
    let capabilities = from_value(json!({
        "workspace": {"workspaceEdit": {"documentChanges":true}},
        "textDocument": {"codeAction": {"resolveSupport": {"properties":["edit"]}, "dataSupport":true}}
    })).unwrap();
    let mut client = TestLspClient::start_with_capabilities(
        &scratch.0,
        &[&root],
        Hooks::default(),
        capabilities,
    );
    client.open(&file, 7, INPUT);
    let selected = find_range(INPUT, "concrete");
    assert!(
        actions(
            &mut client,
            &file,
            selected,
            vec![],
            CodeActionKind::QUICKFIX
        )
        .is_empty()
    );
    let [add] = actions(
        &mut client,
        &file,
        selected,
        vec![],
        CodeActionKind::REFACTOR,
    )
    .try_into()
    .unwrap();
    assert_eq!(add.kind, Some(CodeActionKind::REFACTOR_REWRITE));
    assert_eq!(add.title, "Add type annotation");
    assert!(add.edit.is_none());
    let resolved = client
        .roundtrip::<CodeActionResolveRequest>(add.clone())
        .unwrap();
    let edit = versioned_edit(&file, 7, resolved);
    assert_eq!(edit.range, Range::new(selected.end, selected.end));
    let edited = apply(INPUT, vec![edit]);
    assert_eq!(
        edited,
        INPUT.replace("val concrete =", "val concrete: crate::m::Item =")
    );
    client.change(&file, 8, &edited);
    assert!(client.roundtrip::<CodeActionResolveRequest>(add).is_err());
    let ty = find_range(&edited, "crate::m::Item");
    let [remove] = actions(
        &mut client,
        &file,
        ty,
        vec![],
        CodeActionKind::REFACTOR_REWRITE,
    )
    .try_into()
    .unwrap();
    assert_eq!(remove.title, "Remove type annotation");
    let resolved = client
        .roundtrip::<CodeActionResolveRequest>(remove)
        .unwrap();
    assert_eq!(
        apply(&edited, vec![versioned_edit(&file, 8, resolved)]),
        INPUT
    );
    let erased = find_range(&edited, "erased");
    assert!(actions(&mut client, &file, erased, vec![], CodeActionKind::REFACTOR).is_empty());
    client.shutdown();
}

#[test]
fn trait_fixes_admit_only_requested_siblings_before_grouping_and_replay() {
    const INPUT: &str = include_str!("../../tests/fixtures/lsp/actions-siblings.kgr");
    let scratch = Scratch::new();
    let root = scratch.package("actions", INPUT);
    let file = file_uri(&root.join("root.kgr"));
    let capabilities = from_value(json!({
        "textDocument": { "codeAction": { "resolveSupport": { "properties": ["edit"] }, "dataSupport": true } }
    })).unwrap();
    let mut client = TestLspClient::start_with_capabilities(
        &scratch.0,
        &[&root],
        Hooks::default(),
        capabilities,
    );
    client.open(&file, 1, INPUT);
    let diagnostics = client.wait_diagnostics(&file, 1).diagnostics;
    for (code, blocked, supported) in [
        ("E0209", "`MAX`", "`OK`"),
        ("E0228", "`Limit.take`", "`Limit.read`"),
    ] {
        let member = |name: &str| {
            diagnostics
                .iter()
                .find(|item| code_of(item, code) && item.message.contains(name))
                .unwrap_or_else(|| panic!("{diagnostics:?}"))
                .clone()
        };
        let blocked = member(blocked);
        let supported = member(supported);
        assert_eq!(blocked.range, supported.range);
        let rejected = actions(
            &mut client,
            &file,
            blocked.range,
            vec![blocked.clone()],
            CodeActionKind::QUICKFIX,
        );
        assert!(rejected.is_empty(), "{blocked:?}: {rejected:?}");
        let single = quickfix(
            &mut client,
            &file,
            supported.clone(),
            "Implement missing Limit members",
        );
        assert_eq!(
            actions(
                &mut client,
                &file,
                supported.range,
                vec![blocked, supported],
                CodeActionKind::QUICKFIX
            ),
            slice::from_ref(&single)
        );
        let edited = resolve_and_apply(&mut client, &file, INPUT, single);
        assert!(edited.contains("const OK: bool = false;"), "{edited}");
        assert!(
            edited.contains("fn read(self) -> bool { todo() }"),
            "{edited}"
        );
        assert_eq!(edited.matches("const MAX").count(), 1);
        assert_eq!(edited.matches("fn take").count(), 1);
    }
    client.shutdown();
}

#[test]
fn missing_labels_replay_one_trigger_for_the_entire_literal() {
    const INPUT: &str = include_str!("../../tests/fixtures/lsp/actions-missing.kgr");
    let scratch = Scratch::new();
    let root = scratch.package("actions", INPUT);
    let file = file_uri(&root.join("root.kgr"));
    let capabilities = from_value(json!({
        "workspace": { "workspaceEdit": { "documentChanges": true } },
        "textDocument": { "codeAction": { "resolveSupport": { "properties": ["edit"] }, "dataSupport": true } }
    })).unwrap();
    let mut client = TestLspClient::start_with_capabilities(
        &scratch.0,
        &[&root],
        Hooks::default(),
        capabilities,
    );
    let with_other_error = INPUT.replace("        Signal::Done => 4,\n", "");
    let broken = with_other_error.replace("        ready,\n        amount,\n", "");
    client.open(&file, 1, &broken);
    let diagnostics = client.wait_diagnostics(&file, 1).diagnostics;
    let labels = diagnostics
        .iter()
        .filter(|item| code_of(item, "E0222"))
        .collect::<Vec<_>>();
    let [first, second] = labels.as_slice() else {
        panic!("{diagnostics:?}")
    };
    assert_eq!(first.range, second.range);
    assert_ne!(first.message, second.message);
    let single = quickfix(&mut client, &file, (*second).clone(), "Fill missing fields");
    let all = actions(
        &mut client,
        &file,
        Range::new(Position::default(), find_range(&broken, "=> 3,").end),
        diagnostics,
        CodeActionKind::QUICKFIX,
    );
    assert_eq!(all.len(), 2, "{all:?}");
    assert!(all.contains(&single));
    let resolved = client
        .roundtrip::<CodeActionResolveRequest>(single)
        .unwrap();
    let repaired = apply(&broken, vec![versioned_edit(&file, 1, resolved)]);
    assert_eq!(repaired, with_other_error);

    let missing = broken.replace("fn pack(amount:", "fn pack(value:");
    client.change(&file, 2, &missing);
    let trigger = client
        .wait_diagnostics(&file, 2)
        .diagnostics
        .into_iter()
        .find(|item| code_of(item, "E0222"))
        .unwrap();
    let action = quickfix(
        &mut client,
        &file,
        trigger,
        "Fill missing fields with TODOs",
    );
    assert_eq!(action.is_preferred, Some(false));
    let resolved = client
        .roundtrip::<CodeActionResolveRequest>(action)
        .unwrap();
    let repaired = apply(&missing, vec![versioned_edit(&file, 2, resolved)]);
    assert_eq!(
        repaired,
        with_other_error
            .replace("fn pack(amount:", "fn pack(value:")
            .replace("        amount,\n", "        amount: todo(),\n")
    );
    client.shutdown();
}

#[test]
fn compiler_actions_require_versioned_edits_and_recheck_their_evidence() {
    let scratch = Scratch::new();
    let root = scratch.package("actions", ARGUMENTS);
    fs::write(root.join("api.kgr"), SPEND).unwrap();
    let file = file_uri(&root.join("root.kgr"));
    let api = file_uri(&root.join("api.kgr"));
    let capabilities = from_value(json!({
        "workspace": { "workspaceEdit": { "documentChanges": true } },
        "textDocument": {
            "publishDiagnostics": { "relatedInformation": true },
            "codeAction": { "resolveSupport": { "properties": ["edit"] }, "dataSupport": true }
        }
    }))
    .unwrap();
    let mut client = TestLspClient::start_with_capabilities(
        &scratch.0,
        &[&root],
        Hooks::default(),
        capabilities,
    );
    client.open(&file, 37, ARGUMENTS);
    let publication = client.wait_diagnostics(&file, 37);
    let item = |code| {
        publication
            .diagnostics
            .iter()
            .find(|d| code_of(d, code))
            .unwrap_or_else(|| panic!("missing {code}: {publication:?}"))
            .clone()
    };
    let mismatch = item("E0204");
    let at = find_range(ARGUMENTS, "\"42\"");
    assert_eq!(mismatch.range, at);
    let related = mismatch.related_information.as_ref().unwrap();
    assert_eq!(related.len(), 1);
    assert_eq!(
        related[0].location,
        Location::new(api.clone(), find_range(SPEND, "amount: i32"))
    );
    assert!(mismatch.message.contains("expected `i32`"), "{mismatch:?}");
    let missing = item("E0301");
    assert!(
        missing.message.contains("unguarded arm") && missing.message.contains("_ => <value>"),
        "{missing:?}"
    );
    // A partially covered match still needs its diagnostic, not just a caret.
    let inside = find_range(ARGUMENTS, "Choice::Left").start;
    assert!(
        actions(
            &mut client,
            &file,
            Range::new(inside, inside),
            vec![],
            CodeActionKind::QUICKFIX,
        )
        .is_empty()
    );
    match_action(actions(
        &mut client,
        &file,
        missing.range,
        vec![missing],
        CodeActionKind::QUICKFIX,
    ));

    let choose = |client: &mut TestLspClient, diagnostic| {
        quickfix(
            client,
            &file,
            diagnostic,
            "pass an integer literal of type `i32`",
        )
    };
    let first = choose(&mut client, mismatch.clone());
    assert!(first.data.is_some() && first.edit.is_none());
    assert_eq!(first.is_preferred, Some(false));

    // Text can be identical while the client has advanced its edit version.
    client.change(&file, 38, ARGUMENTS);
    let stale = client
        .roundtrip::<CodeActionResolveRequest>(first)
        .unwrap_err();
    assert!(
        stale.message.contains("stale") || stale.message.contains("current document"),
        "{stale:?}"
    );
    let second = choose(&mut client, mismatch);
    // The edit is still byte-for-byte plausible after the callee moves.
    let moved = format!("// moved\n{SPEND}");
    client.open(&api, 19, &moved);
    let stale = client
        .roundtrip::<CodeActionResolveRequest>(second)
        .unwrap_err();
    assert!(stale.message.contains("stale"), "{stale:?}");
    let expected = find_range(&moved, "amount: i32");
    let refreshed = client.wait_publication(|p| {
        p.uri == file
            && p.version == Some(38)
            && p.diagnostics.iter().any(|d| {
                code_of(d, "E0204")
                    && d.related_information
                        .as_ref()
                        .is_some_and(|infos| infos.iter().any(|i| i.location.range == expected))
            })
    });
    let fresh = refreshed
        .diagnostics
        .into_iter()
        .find(|d| code_of(d, "E0204"))
        .unwrap();
    let action = choose(&mut client, fresh);
    let resolved = client
        .roundtrip::<CodeActionResolveRequest>(action)
        .unwrap();
    let edit = versioned_edit(&file, 38, resolved);
    assert_eq!(edit, TextEdit::new(at, "42".into()));
    let updated = apply(ARGUMENTS, vec![edit]);
    assert_eq!(updated, ARGUMENTS.replace("\"42\"", "42"));
    client.change(&file, 39, &updated);
    let after = client.wait_diagnostics(&file, 39);
    let missing = after
        .diagnostics
        .iter()
        .find(|d| code_of(d, "E0301"))
        .unwrap()
        .clone();
    let scaffold = match_action(actions(
        &mut client,
        &file,
        missing.range,
        vec![missing],
        CodeActionKind::QUICKFIX,
    ));
    let resolved = client
        .roundtrip::<CodeActionResolveRequest>(scaffold)
        .unwrap();
    let repaired = apply(&updated, vec![versioned_edit(&file, 39, resolved)]);
    assert_eq!(
        repaired,
        updated.replace(
            "Choice::Left => 1,",
            "Choice::Left => 1,\n        Choice::Right => todo(),"
        )
    );
    client.change(&file, 40, &repaired);
    assert_repaired_match(&mut client, &file, 40, &repaired);
    assert!(!after.diagnostics.iter().any(|d| code_of(d, "E0204")));
    client.shutdown();
}

#[test]
fn empty_match_caret_and_diagnostic_replay_the_same_versioned_quickfix() {
    const INPUT: &str = include_str!("../../tests/fixtures/lsp/protocol-match.kgr");
    const CHOICES: &str = include_str!("../../tests/fixtures/lsp/protocol-match-choices.kgr");
    let scratch = Scratch::new();
    let root = scratch.package("actions", INPUT);
    let file = file_uri(&root.join("root.kgr"));
    let choices = root.join("choices.kgr");
    fs::write(&choices, CHOICES).unwrap();
    let choices = file_uri(&choices);
    let capabilities = from_value(json!({
        "workspace": { "workspaceEdit": { "documentChanges": true } },
        "textDocument": {
            "codeAction": { "resolveSupport": { "properties": ["edit"] }, "dataSupport": true }
        }
    }))
    .unwrap();
    let mut client = TestLspClient::start_with_capabilities(
        &scratch.0,
        &[&root],
        Hooks::default(),
        capabilities,
    );
    client.open(&file, 7, INPUT);
    let missing = diagnostic(&mut client, &file, 7, "E0301");
    let scrutinee = Range::new(
        find_range(INPUT, "match ").end,
        find_range(INPUT, "match value").end,
    );
    assert_eq!(missing.range, scrutinee);
    let inside = find_range(INPUT, "match value {\n    ").end;
    let caret = Range::new(inside, inside);
    assert!(actions(&mut client, &file, caret, vec![], CodeActionKind::REFACTOR).is_empty());
    let outside = Range::new(scrutinee.start, scrutinee.start);
    assert!(
        actions(
            &mut client,
            &file,
            outside,
            vec![],
            CodeActionKind::QUICKFIX
        )
        .is_empty()
    );

    let at_caret = |client: &mut TestLspClient| {
        match_action(actions(
            client,
            &file,
            caret,
            vec![],
            CodeActionKind::QUICKFIX,
        ))
    };
    // Moving the enum changes the target evidence but neither the caller nor the edit.
    let stale = at_caret(&mut client);
    let moved = format!("// moved\n{CHOICES}");
    client.open(&choices, 1, &moved);
    let error = client
        .roundtrip::<CodeActionResolveRequest>(stale)
        .unwrap_err();
    assert!(error.message.contains("stale"), "{error:?}");

    let from_caret = at_caret(&mut client);
    let from_diagnostic = match_action(actions(
        &mut client,
        &file,
        scrutinee,
        vec![missing.clone()],
        CodeActionKind::QUICKFIX,
    ));
    let unfiltered = match_action(actions(&mut client, &file, caret, vec![missing], None));
    let mut resolve = |action| {
        let resolved = client
            .roundtrip::<CodeActionResolveRequest>(action)
            .unwrap();
        versioned_edit(&file, 7, resolved)
    };
    let edit = resolve(from_caret.clone());
    assert_eq!(edit, resolve(from_diagnostic));
    assert_eq!(edit, resolve(unfiltered));
    let repaired = apply(INPUT, vec![edit]);
    assert_eq!(
        repaired,
        INPUT.replace(
            "// Keep this note.",
            "// Keep this note.\n        Choice::Left => core::panic::todo(),\n        Choice::Right => core::panic::todo(),"
        )
    );
    client.change(&file, 8, &repaired);
    assert_repaired_match(&mut client, &file, 8, &repaired);
    assert_eq!(
        client.definition(&file, find_range(&repaired, "Right").start),
        Some(Location::new(choices, find_range(&moved, "Right")))
    );
    let error = client
        .roundtrip::<CodeActionResolveRequest>(from_caret)
        .unwrap_err();
    assert!(error.message.contains("current document"), "{error:?}");
    client.shutdown();
}

#[track_caller]
fn match_action(offered: Vec<CodeAction>) -> CodeAction {
    let [action] = offered.try_into().expect("expected one match quickfix");
    assert_eq!(action.title, "Add missing match arms with TODOs");
    assert_eq!(action.kind, Some(CodeActionKind::QUICKFIX));
    assert_ne!(action.is_preferred, Some(true));
    assert!(action.edit.is_none() && action.data.is_some());
    action
}

fn assert_repaired_match(client: &mut TestLspClient, file: &Uri, version: i32, text: &str) {
    let after = client.wait_publication(|p| &p.uri == file && p.version == Some(version));
    assert!(after.diagnostics.is_empty(), "{after:?}");
    let target = client
        .definition(file, find_range(text, "todo(),").start)
        .unwrap();
    let path = local_file_path(&target.uri).unwrap();
    assert!(path.ends_with("core/panic.kgr"), "{path:?}");
    assert_eq!(
        target.range,
        find_range(&fs::read_to_string(path).unwrap(), "todo")
    );
}

#[test]
fn stale_host_overlay_blocks_fixes_until_the_published_signature_matches() {
    const HOST: &str = include_str!("../../tests/fixtures/native-echo-input.kgr");
    const RENAMED: &str = include_str!("../../tests/fixtures/native-echo.kgr");
    let scratch = Scratch::new();
    let caller = include_str!("../../tests/fixtures/native-doc-client.kgr")
        .replace("echo(1)", "echo(\"42\")");
    let root = scratch.package("actions", &caller);
    let manifest = root.join("Kagari.toml");
    let base = fs::read_to_string(&manifest).unwrap();
    fs::write(
        manifest,
        format!("{base}[dependencies]\ndemo = {{ host = 'vendor' }}\n"),
    )
    .unwrap();
    let directory = root.join(DEFAULT_DIRECTORY);
    let owner = ModuleIdentity::root("vendor");
    let provider = SourceFile::new_in_module("host.kgr", HOST, owner.clone()).unwrap();
    let evidence = Evidence::capture(&provider, &Default::default(), &Default::default()).unwrap();
    publish(&directory, vec![(owner, evidence.header() + HOST)]).unwrap();
    let exports = load(&directory, true).unwrap();
    let host = file_uri(exports[0].key.as_ref());
    let file = file_uri(&root.join("root.kgr"));
    let capabilities = from_value(json!({
        "workspace": { "workspaceEdit": { "documentChanges": true } }
    }))
    .unwrap();
    let mut client = TestLspClient::start_with_capabilities(
        &scratch.0,
        &[&root],
        Hooks::default(),
        capabilities,
    );
    client.open(&file, 1, &caller);
    let mismatch = diagnostic(&mut client, &file, 1, "E0204");
    let request = CodeActionParams {
        text_document: TextDocumentIdentifier::new(file.clone()),
        range: mismatch.range,
        context: CodeActionContext {
            diagnostics: vec![mismatch],
            only: Some(vec![CodeActionKind::QUICKFIX]),
            trigger_kind: None,
        },
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
    };
    let fix = |client: &mut TestLspClient| {
        let actions = client
            .roundtrip::<CodeActionRequest>(request.clone())
            .unwrap()
            .unwrap();
        let [CodeActionOrCommand::CodeAction(action)] = actions.as_slice() else {
            panic!("one numeric quick fix expected: {actions:?}")
        };
        assert_eq!(versioned_edit(&file, 1, action.clone()).new_text, "42");
    };
    fix(&mut client);

    // The open overlay can replace the comment but cannot replace its evidence.
    client.open(&host, 1, RENAMED);
    let error = client
        .roundtrip::<CodeActionRequest>(request.clone())
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::RequestFailed as i32);
    assert!(
        error.message.contains("stale Host declaration vendor"),
        "{error:?}"
    );
    let [message] = client.messages.as_slice() else {
        panic!(
            "expected one stale declaration notification: {:?}",
            client.messages
        );
    };
    assert_eq!(message.typ, MessageType::ERROR);
    assert_eq!(message.message, error.message);
    client.change(&host, 2, &format!("// unsaved documentation\n{HOST}"));
    fix(&mut client);
    client.shutdown();
}

#[test]
fn collection_quickfix_removes_only_the_type_argument_separator() {
    let source = include_str!("../../tests/fixtures/lsp/completion-iterator.kgr");
    let broken = source.replace("Vec::[", "/* 📦 */ Vec::/* type */<i32>::[");
    let scratch = Scratch::new();
    let root = scratch.package("actions", &broken);
    let file = file_uri(&root.join("root.kgr"));
    let capabilities = from_value(json!({
        "workspace": { "workspaceEdit": { "documentChanges": true } }
    }))
    .unwrap();
    let mut client = TestLspClient::start_with_capabilities(
        &scratch.0,
        &[&root],
        Hooks::default(),
        capabilities,
    );
    client.open(&file, 7, &broken);
    let error = diagnostic(&mut client, &file, 7, "E0065");
    let range = find_range(&broken, "::");
    assert_eq!(error.range, range);
    let action = quickfix(
        &mut client,
        &file,
        error,
        "remove `::` before collection type arguments",
    );
    let edit = versioned_edit(&file, 7, action);
    assert_eq!(edit.range, range);
    assert!(edit.new_text.is_empty());
    assert_eq!(
        apply(&broken, vec![edit]),
        source.replace("Vec::[", "/* 📦 */ Vec/* type */<i32>::[")
    );
    client.shutdown();
}

#[test]
fn clients_without_resolve_data_only_get_edits_when_versions_are_protected() {
    let scratch = Scratch::new();
    let root = scratch.package("actions", ARGUMENTS);
    fs::write(root.join("api.kgr"), SPEND).unwrap();
    let file = file_uri(&root.join("root.kgr"));
    for versioned in [false, true] {
        let capabilities = from_value(json!({
            "workspace": { "workspaceEdit": { "documentChanges": versioned } },
            "textDocument": { "codeAction": { "resolveSupport": { "properties": ["edit"] } } }
        }))
        .unwrap();
        let mut client = TestLspClient::start_with_capabilities(
            &scratch.0,
            &[&root],
            Hooks::default(),
            capabilities,
        );
        client.open(&file, 11, ARGUMENTS);
        let mismatch = diagnostic(&mut client, &file, 11, "E0204");
        assert!(
            mismatch.message.contains("pass an integer literal"),
            "{mismatch:?}"
        );
        let offered = actions(
            &mut client,
            &file,
            mismatch.range,
            vec![mismatch],
            CodeActionKind::QUICKFIX,
        );
        if versioned {
            let [action] = offered.as_slice() else {
                panic!("{offered:?}")
            };
            assert!(action.data.is_none());
            assert_eq!(versioned_edit(&file, 11, action.clone()).new_text, "42");
        } else {
            assert!(offered.is_empty(), "{offered:?}");
        }
        client.shutdown();
    }
}

fn versioned_edit(file: &Uri, version: i32, action: CodeAction) -> TextEdit {
    let edit = action.edit.unwrap();
    assert!(edit.changes.is_none());
    let Some(DocumentChanges::Edits(changes)) = edit.document_changes else {
        panic!("expected versioned edits")
    };
    let [change] = changes.as_slice() else {
        panic!("{changes:?}")
    };
    assert_eq!(&change.text_document.uri, file);
    assert_eq!(change.text_document.version, Some(version));
    let [OneOf::Left(edit)] = change.edits.as_slice() else {
        panic!("{change:?}")
    };
    edit.clone()
}

fn diagnostic(client: &mut TestLspClient, file: &Uri, version: i32, code: &str) -> Diagnostic {
    let publication = client.wait_diagnostics(file, version);
    publication
        .diagnostics
        .into_iter()
        .find(|item| code_of(item, code))
        .unwrap_or_else(|| panic!("missing diagnostic {code} at version {version}"))
}

fn code_of(item: &Diagnostic, code: &str) -> bool {
    matches!(&item.code, Some(NumberOrString::String(value)) if value == code)
}

fn quickfix(
    client: &mut TestLspClient,
    file: &Uri,
    diagnostic: Diagnostic,
    title: &str,
) -> CodeAction {
    let offered = actions(
        client,
        file,
        diagnostic.range,
        vec![diagnostic],
        CodeActionKind::QUICKFIX,
    );
    offered
        .iter()
        .find(|action| action.title == title)
        .cloned()
        .unwrap_or_else(|| panic!("missing action {title}: {offered:?}"))
}

fn actions(
    client: &mut TestLspClient,
    file: &Uri,
    range: Range,
    diagnostics: Vec<Diagnostic>,
    kind: impl Into<Option<CodeActionKind>>,
) -> Vec<CodeAction> {
    client
        .roundtrip::<CodeActionRequest>(CodeActionParams {
            text_document: TextDocumentIdentifier::new(file.clone()),
            range,
            context: CodeActionContext {
                diagnostics,
                only: kind.into().map(|kind| vec![kind]),
                trigger_kind: None,
            },
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        })
        .unwrap()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|action| match action {
            CodeActionOrCommand::CodeAction(action) => Some(action),
            CodeActionOrCommand::Command(_) => None,
        })
        .collect()
}

fn find_range(text: &str, needle: &str) -> Range {
    let source = SourceFile::new("ranges.kgr", text);
    let start = text.find(needle).unwrap();
    let position = |offset| {
        let position = source.position(offset, PositionEncoding::Utf16).unwrap();
        Position::new(
            position.line.try_into().unwrap(),
            position.character.try_into().unwrap(),
        )
    };
    Range::new(position(start), position(start + needle.len()))
}

fn resolve_and_apply(
    client: &mut TestLspClient,
    file: &Uri,
    text: &str,
    action: CodeAction,
) -> String {
    let mut resolved = client
        .roundtrip::<CodeActionResolveRequest>(action)
        .unwrap();
    let edits = resolved
        .edit
        .take()
        .unwrap()
        .changes
        .unwrap()
        .remove(file)
        .unwrap();
    apply(text, edits)
}

fn apply(text: &str, edits: Vec<TextEdit>) -> String {
    let source = SourceFile::new("input.kgr", text);
    let mut edits: Vec<_> = edits
        .into_iter()
        .map(|edit| {
            let start = offset(&source, edit.range.start).unwrap();
            let end = offset(&source, edit.range.end).unwrap();
            (start..end, edit.new_text)
        })
        .collect();
    edits.sort_by_key(|(range, _)| range.start);
    // Half-open split edits may touch, but cannot overlap or share an insertion point.
    assert!(
        edits
            .windows(2)
            .all(|pair| { pair[0].0.start < pair[1].0.start && pair[0].0.end <= pair[1].0.start })
    );
    let mut updated = text.to_owned();
    for (range, text) in edits.into_iter().rev() {
        updated.replace_range(range, &text);
    }
    updated
}
