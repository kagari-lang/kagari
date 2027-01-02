//! Apply completion edits and verify the capabilities negotiated by the running LSP.

mod composition;
mod postfix_wire;

use super::{API, COMPLETION, apply, code_of, find_range};
use crate::{
    main_loop::Hooks,
    tests::harness::{Scratch, TestLspClient, file_uri},
};
use lsp_server::ErrorCode;
use lsp_types::{
    ClientCapabilities, CompletionItem, CompletionItemKind, CompletionList, CompletionParams,
    CompletionResponse, CompletionTextEdit, DiagnosticSeverity, DidChangeConfigurationParams,
    DidChangeTextDocumentParams, DidCloseTextDocumentParams, Documentation, InsertTextFormat,
    Location, MarkupContent, MarkupKind, Position, Range, TextDocumentContentChangeEvent,
    TextDocumentIdentifier, TextDocumentPositionParams, TextEdit, Uri,
    VersionedTextDocumentIdentifier,
    notification::{DidChangeConfiguration, DidChangeTextDocument, DidCloseTextDocument},
    request::{Completion, ResolveCompletionItem},
};
use serde_json::{from_value, json};
use std::fs;

const CONFLICT: &str = include_str!("../../../tests/fixtures/lsp/actions-namespace-conflict.kgr");
const RENDER: &str = include_str!("../../../tests/fixtures/lsp/completion-render.kgr");
const CALLS: &str = include_str!("../../../tests/fixtures/lsp/signature-values.kgr");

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
        check_primary(branch, snippets, "if $1 {\r\n        $0\r\n    }", "if");
        for label in ["if else", "if val", "while val", "val else"] {
            assert_eq!(
                list.iter().any(|item| item.label == label),
                snippets,
                "{label}"
            );
        }

        let argument = "fn apply(f: fn(i32, bool) -> i32) {} fn main() { apply(cl); }";
        client.change(&file, 3, argument);
        let list = items(&mut client, &file, find_range(argument, "apply(cl").end);
        let closure = list.iter().find(|item| item.label == "closure");
        assert_eq!(closure.is_some(), snippets);
        if let Some(item) = closure {
            check_primary(item, true, "|${1:arg1}, ${2:arg2}| { $0 }", "closure");
            assert_eq!(item.detail.as_deref(), Some("fn(i32, bool) -> i32"));
        }

        let numeric = "fn f(return42:i32)->i32 { 42 }";
        client.change(&file, 4, numeric);
        let pos = find_range(numeric, "42 }").start;
        let item = items(&mut client, &file, pos)
            .into_iter()
            .find(|item| item.label == "return")
            .unwrap();
        check_primary(&item, false, "", "return ");
        assert_eq!(
            apply_completion(numeric, item),
            "fn f(return42:i32)->i32 { return 42 }"
        );
        client.shutdown();
    }
}

#[test]
fn keyword_edits_compose_before_live_siblings() {
    let expected =
        include_str!("../../../tests/fixtures/lsp/completion-keywords.kgr").replace('\n', "\r\n");
    let scratch = Scratch::new();
    let root = scratch.package("keywords", &expected);
    let file = file_uri(&root.join("root.kgr"));
    let capabilities = from_value(json!({
        "textDocument": {"completion": {"completionItem": {"snippetSupport": true}}}
    }))
    .unwrap();
    let mut client = TestLspClient::start_with_capabilities(
        &scratch.0,
        &[&root],
        Hooks::default(),
        capabilities,
    );
    let mut input =
        "fn work() {}\r\n\r\nfn\r\n\r\nfn caller() {\r\n    visit();\r\n}\r\n".to_owned();
    client.open(&file, 1, &input);
    for (version, anchor, label, template, first, second, exit) in [
        (
            2,
            "\r\nfn",
            "fn",
            "fn $1($2) {\r\n    $0\r\n}",
            "visit",
            "",
            "va\r\n    val other = 2;\r\n    fo // keep\r\n    work();",
        ),
        (3, "    va", "val", "val $1 = $2;$0", "count", "42", ""),
        (
            4,
            "    fo",
            "for",
            "for $1 in $2 {\r\n        $0\r\n    }",
            "item",
            "0..count",
            "work();",
        ),
    ] {
        let position = find_range(&input, anchor).end;
        let mut item = items(&mut client, &file, position)
            .into_iter()
            .find(|item| item.label == label)
            .unwrap();
        check_primary(&item, true, template, "");
        assert!(
            item.additional_text_edits
                .as_ref()
                .is_none_or(Vec::is_empty)
        );
        let Some(CompletionTextEdit::Edit(edit)) = &mut item.text_edit else {
            unreachable!()
        };
        assert_eq!(
            edit.range,
            Range::new(
                Position::new(position.line, position.character - 2),
                position
            )
        );
        edit.new_text = edit
            .new_text
            .replace("$1", first)
            .replace("$2", second)
            .replace("$0", exit);
        client.notify::<DidChangeTextDocument>(DidChangeTextDocumentParams {
            text_document: VersionedTextDocumentIdentifier::new(file.clone(), version),
            content_changes: vec![TextDocumentContentChangeEvent {
                range: Some(edit.range),
                range_length: None,
                text: edit.new_text.clone(),
            }],
        });
        input = apply_completion(&input, item);
    }
    assert_eq!(input, expected);
    for (usage, name) in [
        ("visit();", "visit"),
        ("count {", "count"),
        ("work();\r\n}", "work"),
    ] {
        assert_eq!(
            client.definition(&file, find_range(&input, usage).start),
            Some(Location::new(file.clone(), find_range(&expected, name)))
        );
    }
    client.shutdown();
}

#[test]
fn plain_keywords_preserve_the_right_token_and_its_separator() {
    let scratch = Scratch::new();
    let root = scratch.package("plain", "");
    let file = file_uri(&root.join("root.kgr"));
    let mut client = TestLspClient::start(&scratch.0, &[&root], Hooks::default());
    client.open(&file, 1, "");
    for (version, marked, label, spelling) in [
        (2, "fn f() { /*😀*/ ¦inc(1) }", "return", "return "),
        (3, "fn f() { ¦ inc(1) }", "return", "return"),
        (4, "fn f() { ¦(1) }", "return", "return"),
        (5, "¦fn next() {}", "pub", "pub "),
        (6, "fn f() { ¦val other = 2; }", "var", "var "),
        (7, "fn f() { ¦/*keep*/inc(1) }", "return", "return"),
    ] {
        let input = marked.replace('¦', "");
        client.change(&file, version, &input);
        let position = find_range(marked, "¦").start;
        let list = items(&mut client, &file, position);
        assert!(!list.iter().any(|item| item.label == "async fn"));
        let item = list.into_iter().find(|item| item.label == label).unwrap();
        check_primary(&item, false, "", spelling);
        let Some(CompletionTextEdit::Edit(edit)) = &item.text_edit else {
            unreachable!()
        };
        assert_eq!(edit.range, Range::new(position, position));
        assert_eq!(
            apply_completion(&input, item),
            marked.replace('¦', spelling)
        );
    }
    let partial = "fn f() { retjunk inc(1) }";
    client.change(&file, 8, partial);
    let item = items(&mut client, &file, find_range(partial, "ret").end)
        .into_iter()
        .find(|item| item.label == "return")
        .unwrap();
    check_primary(&item, false, "", "return");
    assert_eq!(apply_completion(partial, item), "fn f() { return inc(1) }");
    client.shutdown();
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
            // Short queries admit substrings, but not ordered subsequences yet.
            assert!(
                matches.iter().any(|name| name == "RangeFull"),
                "{matches:?}"
            );
            assert!(
                matches
                    .iter()
                    .all(|name| name.to_ascii_lowercase().contains(prefix)),
                "{matches:?}"
            );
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
    const INPUT: &str = include_str!("../../../tests/fixtures/lsp/completion-method-import.kgr");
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
    for spelling in ["draft;", "draft::"] {
        assert_eq!(
            client.definition(&file, find_range(&edited, spelling).start),
            Some(Location::new(draft.clone(), Range::default())),
            "{spelling}"
        );
    }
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
    let completed = apply_completion(nested, item);
    assert_eq!(
        completed,
        "mod tools { struct Inbox {} mod taken; pub mod inbox; }"
    );
    client.change(&file, 6, &completed);
    assert_eq!(
        client.definition(&file, find_range(&completed, "inbox;").start),
        Some(Location::new(
            file_uri(&root.join("tools/inbox/mod.kgr")),
            Range::default()
        ))
    );
    for (version, recover, anchor) in [
        (7, "mod tools { struct inbox {} mod inb; }", "mod inb"),
        (8, "mod pub mod next;", "mod "),
        (9, "mod value struct T {}", "mod "),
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

fn apply_completion(text: &str, item: CompletionItem) -> String {
    let Some(CompletionTextEdit::Edit(edit)) = item.text_edit else {
        panic!("missing completion edit")
    };
    let mut edits = item.additional_text_edits.unwrap_or_default();
    edits.push(edit);
    apply(text, edits)
}

#[test]
fn import_leaf_follows_the_absolute_route_but_expressions_keep_local_shadowing() {
    const SOURCE: &str = include_str!("../../../tests/fixtures/lsp/completion-route.kgr");
    let scratch = Scratch::new();
    let provider = "pub fn fetch() -> i32 { 7 }";
    let lib = scratch.package("provider", provider);
    let app = scratch.package("app", SOURCE);
    let manifest = app.join("Kagari.toml");
    fs::write(
        &manifest,
        fs::read_to_string(&manifest).unwrap()
            + "[dependencies]\napi={package='provider',path='../provider'}\n",
    )
    .unwrap();
    let file = file_uri(&app.join("root.kgr"));
    let mut client = TestLspClient::start(&scratch.0, &[&app], Hooks::default());
    let draft = SOURCE.replace("{fetch as", "{fe as");
    client.open(&file, 1, &draft);
    let select = |client: &mut TestLspClient, text: &str, marker: &str| {
        items(client, &file, find_range(text, marker).end)
            .into_iter()
            .find(|i| i.label == "fetch")
            .unwrap()
    };
    let item = select(&mut client, &draft, "::{fe");
    assert_eq!(item.detail.as_deref(), Some("fn() -> i32"));
    let edited = apply_completion(&draft, item);
    assert_eq!(edited, SOURCE);
    client.change(&file, 2, &edited);
    for marker in ["fetch as", "load()"] {
        assert_eq!(
            client.definition(&file, find_range(&edited, marker).start),
            Some(Location::new(
                file_uri(&lib.join("root.kgr")),
                find_range(provider, "fetch")
            ))
        );
    }
    let local = SOURCE
        .replace("use api", "use self::api")
        .replace("-> i32", "-> bool")
        .replace("load()", "api::fetch()");
    client.change(&file, 3, &local);
    for marker in ["::{fe", "api::fe"] {
        let item = select(&mut client, &local, marker);
        assert_eq!(item.detail.as_deref(), Some("fn() -> bool"));
        assert_eq!(apply_completion(&local, item), local);
    }
    client.shutdown();
}

#[test]
fn negotiated_method_edits_never_turn_into_field_reads_or_the_reverse() {
    const SOURCE: &str = include_str!("../../../tests/fixtures/lsp/completion-choices.kgr");
    for support in [true, false] {
        let scratch = Scratch::new();
        let draft = SOURCE.replacen("direct(worker.make());", "direct(worker.ma);", 1);
        let app = scratch.package("choices", &draft);
        let file = file_uri(&app.join("root.kgr"));
        let caps = from_value(
            json!({"textDocument":{"completion":{"completionItem":{"snippetSupport":support}}}}),
        )
        .unwrap();
        let mut client =
            TestLspClient::start_with_capabilities(&scratch.0, &[&app], Hooks::default(), caps);
        client.open(&file, 1, &draft);
        let find = |client: &mut TestLspClient, source: &str, marker: &str, label: &str| {
            items(client, &file, find_range(source, marker).end)
                .into_iter()
                .filter(|i| i.label == label)
                .collect::<Vec<_>>()
        };
        let menu = find(&mut client, &draft, "direct(worker.ma", "make");
        let field = menu
            .iter()
            .find(|item| item.kind == Some(CompletionItemKind::FIELD))
            .unwrap();
        check_primary(field, false, "", "make");
        let method = menu
            .iter()
            .find(|item| item.kind == Some(CompletionItemKind::METHOD));
        assert_eq!(method.is_some(), support);
        let grouped = SOURCE.replace("(worker.make)();", "(worker.ma)();");
        client.change(&file, 2, &grouped);
        let [only] = find(&mut client, &grouped, "    (worker.ma", "make")
            .try_into()
            .unwrap();
        assert_eq!(only.kind, Some(CompletionItemKind::METHOD));
        check_primary(&only, false, "", "make");
        assert_eq!(apply_completion(&grouped, only), SOURCE);
        let accepted = if let Some(method) = method {
            check_primary(method, true, "make()$0", "");
            assert!(method.sort_text.as_deref().unwrap().starts_with("0_3"));
            apply_completion(&draft, method.clone()).replace("$0", "")
        } else {
            apply_completion(&draft, field.clone())
        };
        assert_eq!(
            accepted,
            if support {
                SOURCE.to_owned()
            } else {
                SOURCE.replace("direct(worker.make());", "direct(worker.make);")
            }
        );
        client.change(&file, 3, &accepted);
        let mut at = find_range(&accepted, "direct(worker.ma").end;
        at.character -= 1;
        let mut declaration = find_range(&accepted, if support { "fn make" } else { "val make" });
        declaration.start.character = declaration.end.character - 4;
        assert_eq!(
            client.definition(&file, at),
            Some(Location::new(file.clone(), declaration))
        );
        if support {
            let existing = find(&mut client, &accepted, "direct(worker.ma", "make");
            assert_eq!(existing.len(), 1);
            check_primary(&existing[0], false, "", "make");
            let [work] = find(&mut client, &accepted, "take(wo", "work")
                .try_into()
                .unwrap();
            check_primary(&work, false, "", "work");
            assert!(work.sort_text.as_deref().unwrap().starts_with("0_"));
            let factories = SOURCE
                .replace("Worker::factory()", "Worker::fa")
                .replace("direct(worker.make());", "direct(worker.bu);");
            client.change(&file, 4, &factories);
            let [factory] = find(&mut client, &factories, "Worker::fa", "factory")
                .try_into()
                .unwrap();
            check_primary(&factory, true, "factory()$0", "");
            let [build] = find(&mut client, &factories, "worker.bu", "build")
                .try_into()
                .unwrap();
            check_primary(&build, true, "build()$0", "");
            let accepted = apply_completion(&factories, build).replace("$0", "");
            assert!(accepted.contains("use crate::tools::Build as _;"));
            client.change(&file, 5, &accepted);
            let [factory] = find(&mut client, &accepted, "Worker::fa", "factory")
                .try_into()
                .unwrap();
            let complete = apply_completion(&accepted, factory).replace("$0", "");
            assert_eq!(
                complete,
                format!(
                    "use crate::tools::Build as _;\n{}",
                    SOURCE.replace("direct(worker.make());", "direct(worker.build());")
                )
            );
            client.change(&file, 6, &complete);
            let mut implementation = find_range(&complete, "build(self) -> fn() {");
            implementation.end.character = implementation.start.character + "build".len() as u32;
            assert_eq!(
                client.definition(&file, find_range(&complete, "build()").start),
                Some(Location::new(file.clone(), implementation))
            );
            client.notify::<DidChangeConfiguration>(DidChangeConfigurationParams {
                settings: json!({"kagari":{"completion":{"callableSnippets":"none"}}}),
            });
            client.change(&file, 7, &draft);
            let [plain] = find(&mut client, &draft, "direct(worker.ma", "make")
                .try_into()
                .unwrap();
            assert_eq!(plain.kind, Some(CompletionItemKind::FIELD));
            check_primary(&plain, false, "", "make");
            client.change(&file, 8, &factories);
            let [factory] = find(&mut client, &factories, "Worker::fa", "factory")
                .try_into()
                .unwrap();
            check_primary(&factory, false, "", "factory");
            assert!(!factory.sort_text.as_deref().unwrap().starts_with("0_"));
        }
        client.shutdown();
    }
}

#[test]
fn existing_grouped_calls_and_recovered_keyword_heads_preserve_their_suffix() {
    let scratch = Scratch::new();
    let root = scratch.package("groups", "");
    let file = file_uri(&root.join("root.kgr"));
    let caps = from_value(
        json!({"textDocument":{"completion":{"completionItem":{"snippetSupport":true}}}}),
    )
    .unwrap();
    let mut client =
        TestLspClient::start_with_capabilities(&scratch.0, &[&root], Hooks::default(), caps);
    client.open(&file, 1, "");
    for (index, (marked, label, expected)) in [
        ("(¦)();", "work", "(work)();"),
        ("((¦))();", "work", "((work))();"),
        ("lo¦ { break; }", "loop", "loop { break; }"),
        ("ret¦ { work(); }", "return", "return { work(); }"),
    ]
    .into_iter()
    .enumerate()
    {
        let wrap = |body: &str| format!("fn work() {{}} fn run() {{ {body} }}");
        let draft = wrap(&marked.replace('¦', ""));
        let position = Position::new(0, wrap(marked).find('¦').unwrap() as u32);
        let version = 2 + index as i32 * 2;
        client.change(&file, version, &draft);
        let item = items(&mut client, &file, position)
            .into_iter()
            .find(|i| i.label == label)
            .unwrap_or_else(|| panic!("{marked}"));
        let edited = apply_completion(&draft, item);
        assert_eq!(edited, wrap(expected));
        client.change(&file, version + 1, &edited);
        let publication =
            client.wait_publication(|p| p.uri == file && p.version == Some(version + 1));
        assert!(
            !publication
                .diagnostics
                .iter()
                .any(|d| d.severity == Some(DiagnosticSeverity::ERROR)),
            "{publication:?}"
        );
    }
    client.shutdown();
}

#[test]
fn generic_factories_rank_only_compatible_applications() {
    const SOURCE: &str = include_str!("../../../tests/fixtures/lsp/completion-factories.kgr");
    let scratch = Scratch::new();
    let root = scratch.package("factory", SOURCE);
    let file = file_uri(&root.join("root.kgr"));
    let caps = from_value(
        json!({"textDocument":{"completion":{"completionItem":{"snippetSupport":true}}}}),
    )
    .unwrap();
    let mut client =
        TestLspClient::start_with_capabilities(&scratch.0, &[&root], Hooks::default(), caps);
    client.open(&file, 1, SOURCE);
    for (index, (call, draft, marker, label)) in [
        ("take(factory())", "take(fa)", "take(fa", "factory"),
        ("take(s.get())", "take(s.ge)", "take(s.ge", "get"),
        ("take(S::other())", "take(S::ot)", "take(S::ot", "other"),
    ]
    .into_iter()
    .enumerate()
    {
        let draft = SOURCE.replace(call, draft);
        client.change(&file, 2 + index as i32, &draft);
        let item = items(&mut client, &file, find_range(&draft, marker).end)
            .into_iter()
            .find(|i| i.label == label)
            .unwrap();
        assert!(
            item.sort_text.as_deref().unwrap().starts_with("0_3"),
            "{item:?}"
        );
        assert_eq!(apply_completion(&draft, item).replace("$0", ""), SOURCE);
    }
    client.change(&file, 5, SOURCE);
    let publication = client.wait_publication(|p| p.uri == file && p.version == Some(5));
    assert!(
        !publication
            .diagnostics
            .iter()
            .any(|d| d.severity == Some(DiagnosticSeverity::ERROR)),
        "{publication:?}"
    );
    for (version, ty, fits) in [(6, "bool", true), (8, "i32", false)] {
        let draft = SOURCE.replace("id::<bool>", &format!("i::<{ty}>"));
        client.change(&file, version, &draft);
        let item = items(&mut client, &file, find_range(&draft, "take(i").end)
            .into_iter()
            .find(|i| i.label == "id")
            .unwrap();
        check_primary(&item, false, "", "id");
        assert_eq!(
            item.sort_text.as_deref().unwrap().starts_with("0_"),
            fits,
            "{ty}: {item:?}"
        );
        let accepted = apply_completion(&draft, item);
        assert_eq!(accepted, SOURCE.replace("::<bool>", &format!("::<{ty}>")));
        client.change(&file, version + 1, &accepted);
        let publication =
            client.wait_publication(|p| p.uri == file && p.version == Some(version + 1));
        assert_eq!(
            publication
                .diagnostics
                .iter()
                .any(|d| d.severity == Some(DiagnosticSeverity::ERROR)),
            !fits,
            "{publication:?}"
        );
    }
    client.shutdown();
}

#[test]
fn generic_callback_imports_use_checked_substitution_and_bounds() {
    const SOURCE: &str = include_str!("../../../tests/fixtures/lsp/completion-constraints.kgr");
    let scratch = Scratch::new();
    let app = scratch.package("constraints", SOURCE);
    let file = file_uri(&app.join("root.kgr"));
    let caps = from_value(
        json!({"textDocument":{"completion":{"completionItem":{"snippetSupport":true}}}}),
    )
    .unwrap();
    let mut client =
        TestLspClient::start_with_capabilities(&scratch.0, &[&app], Hooks::default(), caps);
    client.open(&file, 1, SOURCE);
    let menu = items(&mut client, &file, find_range(SOURCE, "take(true, id").end);
    let get = |label| {
        menu.iter()
            .find(|item| item.label == label)
            .unwrap_or_else(|| panic!("missing {label}"))
    };
    for label in ["id", "identity"] {
        check_primary(get(label), false, "", label);
    }
    assert!(get("id").sort_text.as_deref().unwrap().starts_with("0_"));
    assert_eq!(
        get("identity").detail.as_deref(),
        Some("fn(x: T) -> T (from crate::api::identity)")
    );
    check_primary(get("closure"), true, "|${1:arg}| { $0 }", "");
    for label in ["blocked", "wrong"] {
        check_primary(get(label), true, &format!("{label}($1)$0"), "");
        assert!(!get(label).sort_text.as_deref().unwrap().starts_with("0_"));
    }
    let accepted = apply_completion(SOURCE, get("identity").clone());
    assert_eq!(
        accepted,
        format!(
            "use crate::api::identity;\n{}",
            SOURCE.replace("true, id)", "true, identity)")
        )
    );
    client.change(&file, 2, &accepted);
    let target = client
        .definition(&file, find_range(&accepted, "identity)").start)
        .unwrap();
    assert_eq!(
        target.range.start.line,
        find_range(&accepted, "fn identity").start.line
    );
    let checked = client.wait_diagnostics(&file, 2);
    assert!(
        !checked
            .diagnostics
            .iter()
            .any(|d| d.severity == Some(DiagnosticSeverity::ERROR)),
        "{checked:?}"
    );
    let draft = SOURCE.replace("true, id)", "true, cons)");
    client.change(&file, 3, &draft);
    let blocked = items(&mut client, &file, find_range(&draft, "true, cons").end)
        .into_iter()
        .find(|i| i.label == "constrained")
        .unwrap();
    check_primary(&blocked, true, "constrained($1)$0", "");
    let gated = SOURCE.replace("Fn (T) -> T>", "Fn (T) -> T + Gate>");
    assert_ne!(gated, SOURCE);
    client.change(&file, 4, &gated);
    let menu = items(&mut client, &file, find_range(&gated, "take(true, id").end);
    let id = menu.iter().find(|i| i.label == "id").unwrap();
    assert!(
        !id.sort_text.as_deref().unwrap().starts_with("0_"),
        "{id:?}"
    );
    assert!(!menu.iter().any(|i| i.label == "closure"));
    let errors = client.wait_diagnostics(&file, 4);
    assert!(
        errors.diagnostics.iter().any(|d| code_of(d, "E0225")),
        "{errors:?}"
    );
    let permitted = format!("{gated}\nimpl Gate for fn(bool) -> bool {{}}\n");
    client.change(&file, 5, &permitted);
    let menu = items(
        &mut client,
        &file,
        find_range(&permitted, "take(true, id").end,
    );
    let id = menu.iter().find(|i| i.label == "id").unwrap();
    check_primary(id, false, "", "id");
    assert!(id.sort_text.as_deref().unwrap().starts_with("0_"), "{id:?}");
    let checked = client.wait_publication(|p| p.uri == file && p.version == Some(5));
    assert!(
        !checked
            .diagnostics
            .iter()
            .any(|d| d.severity == Some(DiagnosticSeverity::ERROR)),
        "{checked:?}"
    );
    client.shutdown();
}
