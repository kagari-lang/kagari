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
    CodeActionParams, CompletionItem, CompletionList, CompletionParams, CompletionResponse,
    CompletionTextEdit, Diagnostic, DiagnosticSeverity, DidChangeConfigurationParams,
    DidCloseTextDocumentParams, DocumentChanges, Documentation, InsertTextFormat, Location,
    MarkupContent, MarkupKind, MessageType, NumberOrString, OneOf, Position, Range,
    TextDocumentIdentifier, TextDocumentPositionParams, TextEdit, Uri,
    notification::{DidChangeConfiguration, DidCloseTextDocument},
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
const RENDER: &str = include_str!("../../tests/fixtures/lsp/completion-render.kgr");
const CALLS: &str = include_str!("../../tests/fixtures/lsp/signature-values.kgr");

#[test]
fn completion_ranks_checked_types_and_applies_negotiated_callable_snippets() {
    for support in [false, true] {
        let scratch = Scratch::new();
        let root = scratch.package("render", RENDER);
        let file = file_uri(&root.join("root.kgr"));
        let capabilities: ClientCapabilities = from_value(json!({
            "textDocument": {"completion": {"completionItem": {
                "snippetSupport": support,
                "labelDetailsSupport": support,
                "documentationFormat": ["plaintext", "markdown"],
                "resolveSupport": { "properties": if support { vec!["documentation"] } else { vec!["detail"] } }
            }}}
        }))
        .unwrap();
        let mut client = TestLspClient::start_with_capabilities(
            &scratch.0,
            &[&root],
            Hooks::default(),
            capabilities,
        );
        client.open(&file, 1, RENDER);
        let read = |client: &mut TestLspClient, marker, label| {
            items(client, &file, find_range(RENDER, marker).end)
                .into_iter()
                .find(|item| item.label == label)
                .expect("completion candidate")
        };
        let choose = read(&mut client, "candidate = palette::CHOO", "choose");
        assert_eq!(choose.detail.as_deref(), Some("fn(index: i32) -> Color"));
        assert_eq!(choose.filter_text.as_deref(), Some("choose"));
        assert!(choose.documentation.is_none());
        assert_eq!(
            choose
                .label_details
                .as_ref()
                .and_then(|label| label.detail.as_deref()),
            support.then_some("(index: i32) -> Color")
        );
        if support {
            let mut altered = choose.clone();
            altered.label_details.as_mut().unwrap().detail = Some("()".into());
            let rejected = client
                .roundtrip::<ResolveCompletionItem>(altered)
                .unwrap_err();
            assert_eq!(rejected.code, ErrorCode::RequestFailed as i32);
            assert!(rejected.message.contains("identity"));
        }
        check_primary(&choose, support, "choose($1)$0", "choose");
        check_primary(
            &read(&mut client, "preset = palette::EM", "empty"),
            support,
            "empty()$0",
            "empty",
        );
        for marker in [
            "existing = palette::CHOO",
            "-> Color = palette::choose",
            "palette::{choose",
        ] {
            check_primary(&read(&mut client, marker, "choose"), false, "", "choose");
        }
        let callback = read(&mut client, "-> Color = palette::choose", "choose");
        assert!(callback.sort_text.as_deref().unwrap().starts_with("0_"));
        let mut round_tripped = choose.clone();
        if !support {
            round_tripped.insert_text_format = None;
            round_tripped.documentation = Some(Documentation::String("client note".into()));
        }
        let applicable = client
            .roundtrip::<ResolveCompletionItem>(round_tripped)
            .unwrap();
        assert_eq!(applicable.text_edit, choose.text_edit);
        assert_eq!(applicable.detail, choose.detail);
        assert_eq!(applicable.sort_text, choose.sort_text);
        assert_eq!(
            applicable.documentation,
            support.then_some(Documentation::MarkupContent(MarkupContent {
                kind: MarkupKind::PlainText,
                value: "Selects a color from the requested index.".into(),
            }))
        );
        if support {
            for (value, expected) in [
                ("none", None),
                ("fillArguments", Some("choose(${1:index})$0")),
                ("addParentheses", Some("choose($1)$0")),
            ] {
                client.notify::<DidChangeConfiguration>(DidChangeConfigurationParams {
                    settings: json!({"kagari": {"completion": {"callableSnippets": value}}}),
                });
                check_primary(
                    &read(&mut client, "candidate = palette::CHOO", "choose"),
                    expected.is_some(),
                    expected.unwrap_or_default(),
                    "choose",
                );
            }
            let list = items(&mut client, &file, find_range(RENDER, "= shade").end);
            for (label, prefix) in [
                ("near", "0_1_"),
                ("Red", "0_2_"),
                ("choose", "0_3_"),
                ("number", "1_"),
            ] {
                let item = list.iter().find(|item| item.label == label).unwrap();
                assert!(
                    item.sort_text.as_deref().unwrap().starts_with(prefix),
                    "{item:?}"
                );
            }
        }
        client.shutdown();
    }
}

#[test]
fn call_slots_and_indented_templates_respect_negotiation_and_existing_punctuation() {
    let scratch = Scratch::new();
    let text = CALLS
        .replace("Some(1)", "So")
        .replace("Event::Pair(12, Some(true))", "Event::Pa")
        .replace("callback(f(1, true), false)", "ca");
    let root = scratch.package("calls", &text);
    let file = file_uri(&root.join("root.kgr"));
    for snippets in [false, true] {
        let capabilities = from_value(json!({
            "textDocument": {"completion": {"completionItem": {"snippetSupport": snippets}}}
        }))
        .unwrap();
        let mut client = TestLspClient::start_with_capabilities(
            &scratch.0,
            &[&root],
            Hooks::default(),
            capabilities,
        );
        client.open(&file, 1, &text);
        client.notify::<DidChangeConfiguration>(DidChangeConfigurationParams {
            settings: json!({"kagari": {"completion": {"callableSnippets": "fillArguments"}}}),
        });
        for (anchor, label, template) in [
            ("_some = So", "Some", "Some($1)$0"),
            ("Event::Pa", "Pair", "Pair($1, $2)$0"),
            ("\n    ca", "callback", "callback($1, $2)$0"),
        ] {
            let list = items(&mut client, &file, find_range(&text, anchor).end);
            let item = list.iter().find(|item| item.label == label).unwrap();
            check_primary(item, snippets, template, label);
            if label == "Pair" {
                for other in ["Empty", "Named"] {
                    check_primary(
                        list.iter().find(|item| item.label == other).unwrap(),
                        false,
                        "",
                        other,
                    );
                }
            }
        }
        let input = "fn f() {\r\n    i;\r\n}";
        client.change(&file, 2, input);
        let list = items(&mut client, &file, Position::new(1, 5));
        let branch = list.iter().find(|item| item.label == "if").unwrap();
        check_primary(
            branch,
            snippets,
            "if ${1:condition} {\r\n        $0\r\n    }",
            "if",
        );
        assert_eq!(list.iter().any(|item| item.label == "if else"), snippets);

        let argument = "fn apply(f: fn(i32, bool) -> i32) {} fn main() { apply(cl); }";
        client.change(&file, 3, argument);
        let list = items(&mut client, &file, find_range(argument, "apply(cl").end);
        let closure = list.iter().find(|item| item.label == "closure");
        assert_eq!(closure.is_some(), snippets);
        if let Some(item) = closure {
            check_primary(item, true, "|${1:arg1}, ${2:arg2}| { $0 }", "closure");
            assert_eq!(item.detail.as_deref(), Some("fn(i32, bool) -> i32"));
        }
        client.shutdown();
    }
}

#[test]
fn named_matches_break_type_ties_and_replace_the_entire_word_only() {
    let scratch = Scratch::new();
    let root = scratch.package("rank", RENDER);
    let file = file_uri(&root.join("root.kgr"));
    let mut client = TestLspClient::start(&scratch.0, &[&root], Hooks::default());
    let text = RENDER
        .replace("number: i32", "idx: i32, index: i32")
        .replace("CHOO(1)", "choose(idx)");
    client.open(&file, 1, &text);
    for (version, ty, first) in [(1, "i32", "index"), (2, "bool", "idx")] {
        let input = text.replace("idx: i32, index: i32", &format!("idx: i32, index: {ty}"));
        if version == 2 {
            client.change(&file, version, &input);
        }
        let position = find_range(&input, "existing = palette::choose(i").end;
        let list = items(&mut client, &file, position);
        let best = &list[0];
        assert_eq!(best.label, first);
        assert!(best.sort_text.as_deref().unwrap().starts_with("0_"));
        let Some(CompletionTextEdit::Edit(edit)) = &best.text_edit else {
            panic!("{best:?}")
        };
        let mut range = find_range(&input, "choose(idx");
        range.start.character = range.end.character - 3;
        assert_eq!(edit.range, range);
        assert_eq!(edit.new_text, first);
    }
    client.shutdown();
}

fn check_primary(item: &CompletionItem, snippets: bool, snippet: &str, plain: &str) {
    let Some(CompletionTextEdit::Edit(edit)) = &item.text_edit else {
        panic!("{item:?}");
    };
    if snippets {
        assert_eq!(item.insert_text_format, Some(InsertTextFormat::SNIPPET));
        assert_eq!(edit.new_text, snippet);
    } else {
        assert_eq!(item.insert_text_format, Some(InsertTextFormat::PLAIN_TEXT));
        assert_eq!(edit.new_text, plain);
    }
}

#[test]
fn auto_import_limit_applies_after_checked_selection_and_is_retriggerable() {
    const INPUT: &str = "mod api;\n\nfn fetch() {\n    NOMINAL_BOUNDARY;\n}\n";
    let scratch = Scratch::new();
    let root = scratch.package("boundary", INPUT);
    let provider = |count| {
        let mut source = (0..count)
            .map(|index| format!("pub fn nominal_boundary_{index:03}() {{}}\n"))
            .collect::<String>();
        source.push_str("fn nominal_boundary_hidden() {}\n");
        source
    };
    let api = root.join("api.kgr");
    fs::write(&api, provider(65)).unwrap();
    let api = file_uri(&api);
    let file = file_uri(&root.join("root.kgr"));
    let mut client = TestLspClient::start(&scratch.0, &[&root], Hooks::default());
    client.open(&api, 1, &provider(65));
    client.open(&file, 1, INPUT);
    let token = find_range(INPUT, "NOMINAL_BOUNDARY");
    let imports = |list: CompletionList| {
        let names = list
            .items
            .into_iter()
            .filter(|item| item.sort_text.as_deref().unwrap().starts_with("4_"))
            .map(|item| item.label)
            .collect::<Vec<_>>();
        (list.is_incomplete, names)
    };
    assert_eq!(
        imports(completion_list(&mut client, &file, token.start)),
        (true, Vec::new())
    );
    let first = imports(completion_list(&mut client, &file, token.end));
    assert_eq!(
        first,
        (
            true,
            (0..64)
                .map(|i| format!("nominal_boundary_{i:03}"))
                .collect()
        )
    );
    assert_eq!(
        imports(completion_list(&mut client, &file, token.end)),
        first
    );
    client.change(&api, 2, &provider(64));
    let exact = imports(completion_list(&mut client, &file, token.end));
    assert_eq!(exact, (false, first.1));

    // A target after the alphabetical cutoff must outrank infix matches.
    let mut many = (0..65)
        .map(|index| format!("pub fn alpha_{index}_fetch_user() {{}}\n"))
        .collect::<String>();
    many.push_str("pub fn fetch_user() {}\npub fn fetch_user_data() {}\n");
    client.change(&api, 3, &many);
    for (version, prefix) in [(2, "fu"), (3, "fus"), (4, "Fusr"), (5, "fetch_user")] {
        let text = INPUT.replace("NOMINAL_BOUNDARY", prefix);
        client.change(&file, version, &text);
        let (incomplete, matches) = imports(completion_list(
            &mut client,
            &file,
            find_range(&text, prefix).end,
        ));
        assert!(incomplete, "{prefix}");
        if prefix == "fu" {
            assert!(matches.is_empty());
        } else {
            assert_eq!(matches.len(), 64);
            assert_eq!(matches[..2], ["fetch_user", "fetch_user_data"], "{prefix}");
        }
    }
    client.shutdown();
}

#[test]
fn auto_import_is_applicable_before_resolve_and_preserved_by_documentation() {
    let scratch = Scratch::new();
    let root = scratch.package("actions", COMPLETION);
    fs::write(root.join("api.kgr"), API).unwrap();
    let file = file_uri(&root.join("root.kgr"));
    let api = file_uri(&root.join("api.kgr"));
    // Even a client that supports deferred edits can keep filtering the
    // original list after the corresponding revision has expired.
    let capabilities: ClientCapabilities = from_value(json!({
        "textDocument": { "completion": { "completionItem": { "labelDetailsSupport": true, "resolveSupport": {
            "properties": ["documentation", "additionalTextEdits"]
        } } } }
    }))
    .unwrap();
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
    assert_eq!(
        item.label_details
            .as_ref()
            .and_then(|label| label.description.as_deref()),
        Some("crate::api::helper")
    );
    let edited = apply_completion(COMPLETION, item.clone());
    let mut altered = item.clone();
    altered.additional_text_edits = Some(vec![TextEdit::new(
        Range::new(Position::new(0, 0), Position::new(0, 0)),
        "use crate::api::hidden;\n".into(),
    )]);
    let rejected = client
        .roundtrip::<ResolveCompletionItem>(altered)
        .unwrap_err();
    assert_eq!(rejected.code, ErrorCode::RequestFailed as i32);
    assert!(rejected.message.contains("identity"));
    let applicable = client
        .roundtrip::<ResolveCompletionItem>(item.clone())
        .unwrap();
    assert_eq!(applicable.text_edit, item.text_edit);
    assert_eq!(applicable.sort_text, item.sort_text);
    assert_eq!(
        applicable.documentation,
        Some(Documentation::MarkupContent(MarkupContent {
            kind: MarkupKind::Markdown,
            value: "Returns the provider value.".into(),
        }))
    );
    assert_eq!(applicable.additional_text_edits, item.additional_text_edits);
    let expected = COMPLETION
        .replacen("mod api;", "use crate::api::helper;\nmod api;", 1)
        .replace("hel()", "helper()");
    assert_eq!(edited, expected);
    assert_eq!(edited.matches("use crate::api::helper;").count(), 1);
    client.change(&file, 2, &edited);
    let stale = client.roundtrip::<ResolveCompletionItem>(item).unwrap_err();
    assert_eq!(stale.code, ErrorCode::RequestFailed as i32);
    assert!(stale.message.contains("revision"));
    assert_eq!(
        client.definition(&file, find_range(&edited, "helper()").start),
        Some(Location::new(api, find_range(API, "helper")))
    );
    client.shutdown();
}

#[test]
fn a_method_import_uses_an_accessible_alias_and_preserves_existing_names() {
    const INPUT: &str = include_str!("../../tests/fixtures/lsp/completion-method-import.kgr");
    let scratch = Scratch::new();
    let root = scratch.package("aliases", INPUT);
    let file = file_uri(&root.join("root.kgr"));
    let capabilities = from_value(json!({
        "textDocument": {"completion": {"completionItem": {
            "snippetSupport": true, "labelDetailsSupport": true
        }}}
    }))
    .unwrap();
    let mut client = TestLspClient::start_with_capabilities(
        &scratch.0,
        &[&root],
        Hooks::default(),
        capabilities,
    );
    let methods = |client: &mut TestLspClient, text: &str| {
        items(client, &file, find_range(text, "x.zo").end)
            .into_iter()
            .filter(|item| item.label == "zoom")
            .collect::<Vec<_>>()
    };
    client.open(&file, 1, INPUT);
    let [item] = methods(&mut client, INPUT).try_into().unwrap();
    check_primary(&item, false, "", "zoom");
    assert!(item.sort_text.as_deref().unwrap().starts_with("4_"));
    let details = item.label_details.as_ref().unwrap();
    assert_eq!(details.detail.as_deref(), Some("(depth: i32) -> i32"));
    assert_eq!(details.description.as_deref(), Some("crate::lib::Lens"));
    let edited = apply_completion(INPUT, item.clone());
    assert_eq!(
        edited,
        INPUT
            .replace("Helper, Tag", "Helper, Tag, Lens as _")
            .replace("x.zo(", "x.zoom(")
    );
    let mut altered = item.clone();
    altered.additional_text_edits = None;
    assert!(
        client
            .roundtrip::<ResolveCompletionItem>(altered)
            .unwrap_err()
            .message
            .contains("identity")
    );
    let resolved = client
        .roundtrip::<ResolveCompletionItem>(item.clone())
        .unwrap();
    assert_eq!(item.additional_text_edits, resolved.additional_text_edits);
    client.change(&file, 2, &edited);
    let publication = client.wait_diagnostics(&file, 2);
    let errors: Vec<_> = publication
        .diagnostics
        .iter()
        .filter(|d| d.severity == Some(DiagnosticSeverity::ERROR))
        .collect();
    assert!(
        matches!(errors.as_slice(), [other] if code_of(other, "E0229")),
        "{errors:?}"
    );
    let [in_scope] = methods(&mut client, &edited).try_into().unwrap();
    assert!(in_scope.additional_text_edits.is_none());
    assert!(!in_scope.sort_text.as_deref().unwrap().starts_with("4_"));

    let blocked = INPUT.replace("pub use self::hidden::Zoom as OtherLens;", "fn Lens() {}");
    client.change(&file, 3, &blocked);
    assert!(methods(&mut client, &blocked).is_empty());

    let nested = INPUT.replace("x.zo(2)", "fusr()");
    client.change(&file, 4, &nested);
    let item = items(&mut client, &file, find_range(&nested, "fusr").end)
        .into_iter()
        .find(|item| item.label == "fetch_user")
        .unwrap();
    let edited = apply_completion(&nested, item);
    assert!(edited.contains("use crate::lib::Public::nested::fetch_user;"));
    assert!(edited.contains("fetch_user()"));
    client.shutdown();
}

#[test]
fn module_declarations_follow_physical_files_and_live_overlays() {
    let scratch = Scratch::new();
    let text = COMPLETION
        .replace("api;", "api; mod ")
        .replace("hel()", "draft::helper()");
    let root = scratch.package("modules", "mod api;");
    let dependency = root.join("backend");
    fs::create_dir(&dependency).unwrap();
    fs::write(
        dependency.join("Kagari.toml"),
        "[package]\nname='backend'\nversion='1.0.0'\nroot='../provider.kgr'\n",
    )
    .unwrap();
    let manifest = root.join("Kagari.toml");
    let package = fs::read_to_string(&manifest).unwrap();
    fs::write(
        &manifest,
        format!("{package}[dependencies]\nbackend={{path='backend'}}\n"),
    )
    .unwrap();
    fs::write(root.join("provider.kgr"), API).unwrap();
    if cfg!(any(windows, target_os = "macos")) {
        fs::create_dir(root.join("Clash")).unwrap();
        fs::write(root.join("Clash/mod.kgr"), "").unwrap();
        fs::write(root.join("clash.kgr"), "").unwrap();
    }
    fs::write(root.join("api.kgr"), API).unwrap();
    fs::write(root.join("for.kgr"), "").unwrap();
    fs::write(root.join("bad-name.kgr"), "").unwrap();
    fs::create_dir_all(root.join("tools/inbox")).unwrap();
    fs::write(root.join("tools/mod.kgr"), "").unwrap();
    fs::write(root.join("tools/inbox/mod.kgr"), "").unwrap();
    fs::write(root.join("tools/taken.kgr"), "").unwrap();
    let file = file_uri(&root.join("root.kgr"));
    let draft = file_uri(&root.join("draft.kgr"));
    let conflict = file_uri(&root.join("tools.kgr"));
    let mut client = TestLspClient::start(&scratch.0, &[&root], Hooks::default());
    client.open(&file, 1, &text);
    let position = find_range(&text, "api; mod ").end;
    let [tools] = items(&mut client, &file, position).try_into().unwrap();
    assert_eq!(tools.label, "tools");
    assert_eq!(tools.detail.as_deref(), Some("tools/mod.kgr"));
    assert_eq!(
        apply_completion(&text, tools),
        text.replace("; mod ", "; mod tools;")
    );
    client.open(&draft, 1, API);
    client.open(&conflict, 1, "");
    let [item] = items(&mut client, &file, position).try_into().unwrap();
    assert_eq!(item.label, "draft");
    let edited = apply_completion(&text, item);
    client.change(&file, 2, &edited);
    assert_eq!(
        client.definition(&file, find_range(&edited, "helper").start),
        Some(Location::new(draft.clone(), find_range(API, "helper")))
    );
    client.change(&file, 3, &text);
    for uri in [draft, conflict] {
        client.notify::<DidCloseTextDocument>(DidCloseTextDocumentParams {
            text_document: TextDocumentIdentifier::new(uri),
        });
    }
    let [item] = items(&mut client, &file, position).try_into().unwrap();
    assert_eq!(item.label, "tools");
    // The dependency cannot see its consumer in its own semantic view.
    // Binding the consumer's entry or child again would break the projection.
    client.change(&file, 4, "mod api;");
    let provider = file_uri(&root.join("provider.kgr"));
    client.open(&provider, 1, "mod ");
    let [item] = items(&mut client, &provider, Position::new(0, 4))
        .try_into()
        .unwrap();
    assert_eq!(item.label, "tools");
    let nested = "mod tools { struct Inbox {} mod taken; pub mod inpartial; }";
    client.change(&file, 5, nested);
    let [item] = items(&mut client, &file, find_range(nested, "mod in").end)
        .try_into()
        .unwrap();
    assert_eq!(
        apply_completion(nested, item),
        "mod tools { struct Inbox {} mod taken; pub mod inbox; }"
    );
    for (version, recover, anchor) in [
        (6, "mod tools { struct inbox {} mod inb; }", "mod inb"),
        (7, "mod pub mod next;", "mod "),
        (8, "mod value struct T {}", "mod "),
    ] {
        client.change(&file, version, recover);
        assert!(
            items(&mut client, &file, find_range(recover, anchor).end).is_empty(),
            "{recover}"
        );
    }
    client.shutdown();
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
    let resolved = client
        .roundtrip::<ResolveCompletionItem>(item.clone())
        .unwrap();
    assert_eq!(resolved.text_edit, item.text_edit);
    assert!(resolved.additional_text_edits.is_none());
    let edited = apply_completion(CONFLICT, resolved);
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
    completion_list(client, file, position).items
}

fn completion_list(client: &mut TestLspClient, file: &Uri, position: Position) -> CompletionList {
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
        CompletionResponse::List(list) => list,
        CompletionResponse::Array(items) => panic!("expected CompletionList, got {items:?}"),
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
