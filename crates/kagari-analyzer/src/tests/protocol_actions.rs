//! Apply code action and auto-import completion edits through the running LSP.

use super::harness::{Scratch, TestLspClient, file_uri};
use crate::{language::offset, main_loop::Hooks};
use kagari_base::identity::ModuleIdentity;
use kagari_hir::host_declarations::Evidence;
use kagari_source::{
    declaration_tree::{DEFAULT_DIRECTORY, load, publish},
    line_index::PositionEncoding,
    source::SourceFile,
};
use lsp_server::ErrorCode;
use lsp_types::{
    ClientCapabilities, CodeAction, CodeActionContext, CodeActionKind, CodeActionOrCommand,
    CodeActionParams, CompletionItem, CompletionParams, CompletionResponse, CompletionTextEdit,
    Diagnostic, DocumentChanges, Location, MessageType, NumberOrString, OneOf, Position, Range,
    TextDocumentIdentifier, TextDocumentPositionParams, TextEdit, Uri,
    request::{CodeActionRequest, CodeActionResolveRequest, Completion, ResolveCompletionItem},
};
use serde_json::{from_value, json};
use std::fs;

const ARGUMENTS: &str = include_str!("../../tests/fixtures/lsp/actions-arguments.kgr");
const SPEND: &str = include_str!("../../tests/fixtures/lsp/actions-spend.kgr");
const API: &str = include_str!("../../tests/fixtures/lsp/actions-api.kgr");
const COMPLETION: &str = include_str!("../../tests/fixtures/lsp/actions-completion.kgr");
const CONFLICT: &str = include_str!("../../tests/fixtures/lsp/actions-namespace-conflict.kgr");
const TRAIT: &str = include_str!("../../tests/fixtures/lsp/actions-trait.kgr");
const ORGANIZE: &str = include_str!("../../tests/fixtures/lsp/actions-organize.kgr");

#[test]
fn completion_auto_import_negotiates_additional_edits_and_resolves_after_application() {
    for deferred in [false, true] {
        let scratch = Scratch::new();
        let root = scratch.package("actions", COMPLETION);
        fs::write(root.join("api.kgr"), API).unwrap();
        let file = file_uri(&root.join("root.kgr"));
        let api = file_uri(&root.join("api.kgr"));
        let properties = if deferred {
            vec!["additionalTextEdits"]
        } else {
            Vec::new()
        };
        let capabilities: ClientCapabilities = from_value(json!({
            "textDocument": { "completion": { "completionItem": { "resolveSupport": { "properties": properties } } } }
        })).unwrap();
        let mut client = TestLspClient::start_with_capabilities(
            &scratch.0,
            &[&root],
            Hooks::default(),
            capabilities,
        );
        client.open(&file, 1, COMPLETION);
        let item = items(&mut client, &file, find_range(COMPLETION, "    hel").end)
            .into_iter()
            .find(|item| item.label == "helper")
            .expect("auto-import helper");
        assert_eq!(item.additional_text_edits.is_none(), deferred);
        let applicable = if deferred {
            client.roundtrip::<ResolveCompletionItem>(item).unwrap()
        } else {
            item
        };
        let edited = apply_completion(COMPLETION, applicable);
        let expected = COMPLETION
            .replacen("mod api;", "use crate::api::helper;\nmod api;", 1)
            .replace("hel()", "helper()");
        assert_eq!(edited, expected);
        assert_eq!(edited.matches("use crate::api::helper;").count(), 1);
        client.change(&file, 2, &edited);
        assert_eq!(
            client.definition(&file, find_range(&edited, "helper()").start),
            Some(Location::new(api, find_range(API, "helper")))
        );
        client.shutdown();
    }
}

#[test]
fn completion_uses_a_primary_qualified_edit_when_the_other_namespace_is_occupied() {
    let scratch = Scratch::new();
    let root = scratch.package("actions", CONFLICT);
    fs::write(root.join("api.kgr"), API).unwrap();
    let file = file_uri(&root.join("root.kgr"));
    let api = file_uri(&root.join("api.kgr"));
    let mut client = TestLspClient::start(&scratch.0, &[&root], Hooks::default());
    client.open(&file, 1, CONFLICT);
    let token = find_range(CONFLICT, "Tok)");
    let position = Position::new(token.end.line, token.end.character - 1);
    let item = items(&mut client, &file, position)
        .into_iter()
        .find(|item| item.detail.as_deref() == Some("crate::api::Token"))
        .expect("qualified type completion");
    assert_eq!(
        item.text_edit,
        Some(CompletionTextEdit::Edit(TextEdit::new(
            Range::new(token.start, position),
            "crate::api::Token".into()
        )))
    );
    assert!(item.additional_text_edits.is_none());
    let edited = apply_completion(CONFLICT, item);
    assert_eq!(edited, CONFLICT.replace("Tok)", "crate::api::Token)"));
    client.change(&file, 2, &edited);
    assert_eq!(
        client.definition(&file, find_range(&edited, "Token)").start),
        Some(Location::new(api, find_range(API, "Token")))
    );
    client.shutdown();
}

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
    let missing = diagnostic(&mut client, &file, 4, "E0228");
    let action = quickfix(
        &mut client,
        &file,
        missing,
        "Implement missing Reader members",
    );
    let implemented = resolve_and_apply(&mut client, &file, TRAIT, action);
    assert!(
        implemented
            .contains("type Item = ();\n    fn read(self, value: i32) -> i32 { return loop {}; }"),
        "{implemented}"
    );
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
    let action = quickfix(&mut client, &file, lint, "Allow unused_parameter in noisy");
    let suppressed = resolve_and_apply(&mut client, &file, &implemented, action);
    assert_eq!(
        suppressed,
        implemented.replacen(
            "fn noisy",
            "#[tool::allow(\"unused_parameter\")]\nfn noisy",
            1
        )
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
    assert!(after.diagnostics.iter().any(|d| code_of(d, "E0301")));
    assert!(!after.diagnostics.iter().any(|d| code_of(d, "E0204")));
    client.shutdown();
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
    kind: CodeActionKind,
) -> Vec<CodeAction> {
    client
        .roundtrip::<CodeActionRequest>(CodeActionParams {
            text_document: TextDocumentIdentifier::new(file.clone()),
            range,
            context: CodeActionContext {
                diagnostics,
                only: Some(vec![kind]),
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

fn items(client: &mut TestLspClient, file: &Uri, position: Position) -> Vec<CompletionItem> {
    match client
        .roundtrip::<Completion>(CompletionParams {
            text_document_position: TextDocumentPositionParams::new(
                TextDocumentIdentifier::new(file.clone()),
                position,
            ),
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
            context: None,
        })
        .unwrap()
        .unwrap()
    {
        CompletionResponse::List(list) => list.items,
        CompletionResponse::Array(items) => items,
    }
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

fn apply_completion(text: &str, item: CompletionItem) -> String {
    let Some(CompletionTextEdit::Edit(edit)) = item.text_edit else {
        panic!("missing completion edit")
    };
    let mut edits = item.additional_text_edits.unwrap_or_default();
    edits.push(edit);
    apply(text, edits)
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
    assert!(edits.windows(2).all(|pair| pair[0].0.end < pair[1].0.start));
    let mut updated = text.to_owned();
    for (range, text) in edits.into_iter().rev() {
        updated.replace_range(range, &text);
    }
    updated
}
