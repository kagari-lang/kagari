//! Observe both halves of postfix completions before and after client edits.

mod match_arms;
mod operations;

use super::{
    Hooks, Scratch, TestLspClient, apply_completion, check_primary, code_of,
    composition::triggered_items, file_uri, find_range, items,
};
use crate::tests::harness::Gate;
use lsp_server::{ErrorCode, RequestId};
use lsp_types::{
    CompletionItem, CompletionItemKind, CompletionTextEdit, DiagnosticSeverity,
    DidChangeConfigurationParams, InsertTextFormat, InsertTextMode, Position, Range, TextEdit, Uri,
    notification::DidChangeConfiguration, request::ResolveCompletionItem,
};
use serde_json::{Value, from_value, json};
use std::sync::Arc;

const MEMBERS: &str = include_str!("../../../../tests/fixtures/lsp/postfix-wire-members.kgr");

fn open(
    scratch: &Scratch,
    text: &str,
    snippets: bool,
    mode: InsertTextMode,
) -> (TestLspClient, Uri) {
    let root = scratch.package("postfix", text);
    let file = file_uri(&root.join("root.kgr"));
    let caps = from_value(json!({"textDocument": {"completion": {
        "completionItem": {
            "snippetSupport": snippets,
            "resolveSupport": {"properties": ["documentation", "additionalTextEdits"]}
        },
        "insertTextMode": mode
    }}}))
    .unwrap();
    let client =
        TestLspClient::start_with_capabilities(&scratch.0, &[&root], Hooks::default(), caps);
    client.open(&file, 1, text);
    (client, file)
}

fn configure(client: &TestLspClient, patch: &Value) {
    client.notify::<DidChangeConfiguration>(DidChangeConfigurationParams {
        settings: json!({"kagari": {"completion": patch}}),
    });
}

fn unique<'a>(menu: &'a [CompletionItem], label: &str) -> &'a CompletionItem {
    let mut matches = menu.iter().filter(|item| item.label == label);
    let item = matches.next().unwrap_or_else(|| {
        let labels: Vec<_> = menu.iter().map(|item| item.label.as_str()).collect();
        panic!("missing {label}: {labels:?}")
    });
    assert!(matches.next().is_none(), "duplicate {label}");
    item
}

fn split(item: &CompletionItem, delete: Range, end: Position, snippet: &str) {
    assert_eq!(item.kind, Some(CompletionItemKind::SNIPPET));
    let preview = match item.label.as_str() {
        "if" => "if expr { … }",
        "not" => "!expr",
        "val" => "val name = expr;",
        "var" => "var name = expr;",
        "return" => "return expr;",
        "for" => "for _ in expr { … }",
        "match" => "match expr { … }",
        other => panic!("unexpected postfix {other}"),
    };
    assert_eq!(item.detail.as_deref(), Some(preview));
    assert_eq!(item.filter_text.as_deref(), Some(item.label.as_str()));
    assert!(item.preselect.is_none());
    assert!(item.commit_characters.is_none());
    assert!(item.command.is_none());
    assert!(item.insert_text.is_none());
    assert_eq!(item.insert_text_format, Some(InsertTextFormat::SNIPPET));
    assert_eq!(
        item.text_edit,
        Some(CompletionTextEdit::Edit(TextEdit::new(
            Range::new(delete.end, end),
            snippet.into(),
        )))
    );
    assert_eq!(
        item.additional_text_edits,
        Some(vec![TextEdit::new(delete, String::new())])
    );
}

#[test]
fn full_if_ranks_after_real_methods_and_applies_once_before_resolve() {
    let scratch = Scratch::new();
    let text = MEMBERS.replace("ifx.ifx()", "ifx.if");
    let (mut client, file) = open(&scratch, &text, true, InsertTextMode::AS_IS);
    let end = find_range(&text, "ifx.if").end;
    let menu = items(&mut client, &file, end);
    let branch = unique(&menu, "if");
    split(
        branch,
        find_range(&text, "ifx."),
        end,
        "if ifx {\n        $0\n    }",
    );
    assert!(branch.label_details.is_none());
    let imported = unique(&menu, "if_other");
    assert_eq!(imported.kind, Some(CompletionItemKind::METHOD));
    assert!(imported.additional_text_edits.is_some());
    let method = unique(&menu, "ifx");
    assert_eq!(method.kind, Some(CompletionItemKind::METHOD));
    assert!(method.additional_text_edits.is_none());
    let rank = branch.sort_text.as_ref().unwrap();
    let mut seen_branch = false;
    for item in &menu {
        seen_branch |= item.label == "if";
        if matches!(
            item.kind,
            Some(CompletionItemKind::FIELD | CompletionItemKind::METHOD)
        ) {
            assert!(
                !seen_branch && item.sort_text.as_ref().unwrap() < rank,
                "{item:?}"
            );
        }
    }
    let accepted = apply_completion(&text, branch.clone()).replace("$0", "pred(1);");
    assert_eq!(
        accepted,
        MEMBERS.replace("ifx.ifx()", "if ifx {\n        pred(1);\n    }")
    );
    check_primary(method, true, "ifx()$0", "");
    assert_eq!(
        apply_completion(&text, method.clone()).replace("$0", ""),
        MEMBERS
    );

    let checked = accepted.replace("pred(2);", "pred(2);\n    val sentinel: bool = 1;");
    recheck(&mut client, &file, &checked);
    client.shutdown();
}

// A separate type error distinguishes a completed check from a diagnostic clear.
fn recheck(client: &mut TestLspClient, file: &Uri, checked: &str) {
    client.change(file, 2, checked);
    let publication = client.wait_diagnostics(file, 2);
    let errors = publication
        .diagnostics
        .iter()
        .filter(|d| d.severity == Some(DiagnosticSeverity::ERROR))
        .collect::<Vec<_>>();
    let sentinel = find_range(checked, "sentinel").start.line;
    assert!(
        matches!(errors.as_slice(), [error] if code_of(error, "E0218") && error.range.start.line == sentinel),
        "{errors:?}"
    );
}

#[test]
fn dot_and_partial_suffix_compose_the_same_unit_tail_without_a_terminator() {
    let scratch = Scratch::new();
    let text = "fn run(ready: bool) {\n    ready.\n}\n";
    let (mut client, file) = open(&scratch, text, true, InsertTextMode::AS_IS);
    let delete = find_range(text, "ready.");
    let initial = triggered_items(&mut client, &file, delete.end, ".");
    let snippet = "if ready {\n        $0\n    }";
    let branch = unique(&initial, "if");
    split(branch, delete, delete.end, snippet);
    let applied = apply_completion(text, branch.clone());
    assert_eq!(applied, text.replace("ready.", snippet));
    for (version, anchor) in [(2, "ready.i"), (3, "ready.if")] {
        let draft = text.replace("ready.", anchor);
        client.change(&file, version, &draft);
        let end = find_range(&draft, anchor).end;
        let menu = items(&mut client, &file, end);
        let branch = unique(&menu, "if");
        split(branch, delete, end, snippet);
        assert_eq!(apply_completion(&draft, branch.clone()), applied);
    }
    client.shutdown();
}

#[test]
fn literal_bytes_and_utf16_ranges_survive_crlf_and_negotiated_indentation() {
    let text = concat!(
        "fn probe(value: String) -> bool { true }\r\n",
        "fn run() {\r\n",
        "\t  probe(r\"😀$0}\\n\").if;\r\n",
        "}\r\n",
    );
    for (mode, indent) in [
        (InsertTextMode::AS_IS, "\t  "),
        (InsertTextMode::ADJUST_INDENTATION, ""),
    ] {
        let scratch = Scratch::new();
        let (mut client, file) = open(&scratch, text, true, mode);
        let end = Position::new(2, 23);
        let menu = items(&mut client, &file, end);
        let branch = unique(&menu, "if");
        let snippet = format!(
            "if {} {{\r\n{indent}    $0\r\n{indent}}}",
            r#"probe(r"😀\$0\}\\n")"#
        );
        split(
            branch,
            Range::new(Position::new(2, 3), Position::new(2, 21)),
            end,
            &snippet,
        );
        assert_eq!(
            apply_completion(text, branch.clone()),
            text.replace(r#"probe(r"😀$0}\n").if"#, &snippet)
        );
        client.shutdown();
    }
}

#[test]
fn unsafe_operands_and_non_prefixes_do_not_rewrite_the_receiver() {
    let scratch = Scratch::new();
    let (mut client, file) = open(&scratch, MEMBERS, true, InsertTextMode::AS_IS);
    for (index, (expression, anchor)) in [
        ("ifx.ifx", "ifx."),
        ("ifx.ifx", "ifx.if"),
        ("ifx.ifx", "ifx.ifx"),
        ("ifx.\n        ifx()", "ifx."),
        ("ifx.i\n        (true)", "ifx.i"),
        ("pred(false).if\n    pred(1)", "pred(false).if"),
        ("ifx.other", "ifx.other"),
        ("ifx.if()", "ifx.if"),
        ("!ifx.if", "!ifx.if"),
        ("ifx /* keep */.if", "keep */.if"),
        ("pred(false).if", "pred(false).if"),
        ("pred(\n        1\n    ).if", ").if"),
        ("(1i32).if", "(1i32).if"),
    ]
    .into_iter()
    .enumerate()
    {
        let text = MEMBERS.replace("ifx.ifx()", expression);
        client.change(&file, i32::try_from(index).unwrap() + 2, &text);
        let menu = items(&mut client, &file, find_range(&text, anchor).end);
        assert!(
            !menu
                .iter()
                .any(|i| i.label == "if" || i.filter_text.as_deref() == Some("if")),
            "{expression}: {menu:?}"
        );
        if expression == "ifx.\n        ifx()" {
            assert_eq!(unique(&menu, "ifx").kind, Some(CompletionItemKind::METHOD));
        }
        if expression == "ifx.ifx" {
            let method = unique(&menu, "ifx");
            check_primary(method, true, "ifx()$0", "");
            // At the dot the right token is untouched. Once the word is
            // entered, ordinary name completion replaces the whole word.
            let expected = if anchor == "ifx." {
                MEMBERS.replace("ifx.ifx()", "ifx.ifx()ifx")
            } else {
                MEMBERS.to_owned()
            };
            assert_eq!(
                apply_completion(&text, method.clone()).replace("$0", ""),
                expected
            );
        }
    }
    client.shutdown();
}

#[test]
fn plain_clients_keep_real_members_and_await_never_becomes_a_split_edit() {
    for snippets in [false, true] {
        let scratch = Scratch::new();
        let text = MEMBERS.replace("task.await", "task.awx");
        let (mut client, file) = open(&scratch, &text, snippets, InsertTextMode::AS_IS);
        for enabled in [false, true] {
            configure(&client, &json!({"postfix": {"enable": enabled}}));
            let menu = items(&mut client, &file, find_range(&text, "task.aw").end);
            let keyword = unique(&menu, "await");
            assert_eq!(keyword.kind, Some(CompletionItemKind::KEYWORD));
            assert!(keyword.additional_text_edits.is_none());
            check_primary(keyword, false, "", "await");
            assert_eq!(apply_completion(&text, keyword.clone()), MEMBERS);
        }
        if !snippets {
            let draft = MEMBERS.replace("ifx.ifx()", "ifx.if");
            client.change(&file, 2, &draft);
            let menu = items(&mut client, &file, find_range(&draft, "ifx.if").end);
            assert!(!menu.iter().any(|i| i.label == "if"));
            check_primary(unique(&menu, "ifx"), false, "", "ifx");
        }
        client.shutdown();
    }
}

#[test]
fn partial_postfix_and_callable_updates_preserve_each_other() {
    let scratch = Scratch::new();
    let text = MEMBERS.replace("ifx.ifx()", "ifx.if");
    let (mut client, file) = open(&scratch, &text, true, InsertTextMode::AS_IS);
    let end = find_range(&text, "ifx.if").end;
    for (patch, postfix, calls) in [
        (json!({"callableSnippets":"none"}), true, false),
        (json!({"postfix":{"enable":false}}), false, false),
        (json!({"callableSnippets":"addParentheses"}), false, true),
        (json!({"callableSnippets":"none"}), false, false),
        (json!({"postfix":{"enable":true}}), true, false),
    ] {
        configure(&client, &patch);
        let menu = items(&mut client, &file, end);
        check_primary(unique(&menu, "ifx"), calls, "ifx()$0", "ifx");
        if postfix {
            split(
                unique(&menu, "if"),
                find_range(&text, "ifx."),
                end,
                "if ifx {\n        $0\n    }",
            );
        } else {
            assert!(!menu.iter().any(|i| i.label == "if"), "{patch}: {menu:?}");
        }
    }
    client.shutdown();
}

#[test]
fn same_bytes_do_not_keep_a_postfix_offer_alive_across_versions_reopens_or_opt_out() {
    let scratch = Scratch::new();
    let text = MEMBERS.replace("ifx.ifx()", "ifx.if");
    let root = scratch.package("postfix", &text);
    let file = file_uri(&root.join("root.kgr"));
    let (gate, hold) = Gate::new("postfix resolve before opt-out");
    let id = RequestId::from(9001);
    let watch = id.clone();
    let mut client = TestLspClient::start_with_capabilities(
        &scratch.0,
        &[&root],
        Hooks {
            request: Some(Arc::new(move |id, _| {
                if *id == watch {
                    hold();
                }
            })),
            ..Hooks::default()
        },
        from_value(
            json!({"textDocument":{"completion":{"completionItem":{"snippetSupport":true}}}}),
        )
        .unwrap(),
    );
    let end = find_range(&text, "ifx.if").end;
    let offer = |client: &mut TestLspClient| unique(&items(client, &file, end), "if").clone();
    let reject = |client: &mut TestLspClient, item| {
        let error = client.roundtrip::<ResolveCompletionItem>(item).unwrap_err();
        assert_eq!(error.code, ErrorCode::RequestFailed as i32);
        assert!(error.message.contains("identity"), "{error:?}");
    };
    client.open(&file, 1, &text);
    let first = offer(&mut client);
    client.change(&file, 2, &text);
    reject(&mut client, first);
    let second = offer(&mut client);
    client.close(&file);
    client.open(&file, 2, &text);
    reject(&mut client, second);

    let fresh = offer(&mut client);
    client.request_with_id::<ResolveCompletionItem>(id.clone(), fresh.clone());
    gate.wait();
    configure(&client, &json!({"postfix": {"enable": false}}));
    client.fence();
    gate.release();
    assert_eq!(
        client.response(&id).unwrap_err().code,
        ErrorCode::ContentModified as i32
    );
    reject(&mut client, fresh);
    client.shutdown();
}

#[test]
fn resolve_preserves_both_edits_and_rejects_tampering_and_stale_inputs() {
    let scratch = Scratch::new();
    let text = MEMBERS.replace("ifx.ifx()", "pred(1).if");
    let root = scratch.package("postfix", &text);
    let file = file_uri(&root.join("root.kgr"));
    let caps = from_value(json!({"textDocument": {"completion": {"completionItem": {
        "snippetSupport": true, "labelDetailsSupport": true,
        "resolveSupport": {"properties": ["documentation", "additionalTextEdits"]}
    }}}}))
    .unwrap();
    let mut client =
        TestLspClient::start_with_capabilities(&scratch.0, &[&root], Hooks::default(), caps);
    client.open(&file, 1, &text);
    let end = find_range(&text, "pred(1).if").end;
    let menu = items(&mut client, &file, end);
    let branch = unique(&menu, "if");
    split(
        branch,
        find_range(&text, "pred(1)."),
        end,
        "if pred(1) {\n        $0\n    }",
    );
    let resolved = client
        .roundtrip::<ResolveCompletionItem>(branch.clone())
        .unwrap();
    assert_eq!(&resolved, branch);
    let mut primary = branch.clone();
    let Some(CompletionTextEdit::Edit(edit)) = &mut primary.text_edit else {
        unreachable!()
    };
    edit.new_text = edit.new_text.replace("pred(1)", "pred(2)");
    let mut deletion = branch.clone();
    deletion.additional_text_edits.as_mut().unwrap()[0]
        .range
        .start
        .character += 1;
    let mut missing = branch.clone();
    missing.additional_text_edits = None;
    let mut filter = branch.clone();
    filter.filter_text = Some("pred(1).if".into());
    let mut preview = branch.clone();
    preview.detail = None;
    let mut label = branch.clone();
    let details = label.label_details.as_mut().unwrap();
    assert_eq!(details.description, branch.detail);
    details.description = None;
    for altered in [primary, deletion, missing, filter, preview, label] {
        let error = client
            .roundtrip::<ResolveCompletionItem>(altered)
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::RequestFailed as i32);
        assert!(error.message.contains("identity"), "{error:?}");
    }
    client.change(&file, 2, &text.replace("pred(1)", "pred(3)"));
    let error = client
        .roundtrip::<ResolveCompletionItem>(branch.clone())
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::RequestFailed as i32);
    assert!(error.message.contains("revision"), "{error:?}");
    client.shutdown();
}
