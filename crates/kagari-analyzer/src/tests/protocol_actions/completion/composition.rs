use super::{
    Hooks, Scratch, TestLspClient, apply_completion, check_primary, file_uri, find_range,
    from_value, items, json,
};
use lsp_types::{
    CompletionContext, CompletionParams, CompletionResponse, CompletionTextEdit,
    CompletionTriggerKind, DidChangeConfigurationParams, DocumentSymbolParams,
    DocumentSymbolResponse, InsertTextFormat, Range, TextDocumentIdentifier,
    TextDocumentPositionParams, Uri,
    notification::DidChangeConfiguration,
    request::{Completion, DocumentSymbolRequest},
};

const SOURCE: &str = include_str!("../../../../tests/fixtures/lsp/completion-applications.kgr");

#[test]
fn colon_trigger_completes_a_type_family_before_the_next_field() {
    let source = include_str!("../../../../tests/fixtures/lsp/completion-family.kgr");
    let scratch = Scratch::new();
    let root = scratch.package("family", source);
    let file = file_uri(&root.join("root.kgr"));
    for (snippets, suffix) in [(true, "<i32>"), (true, ""), (false, "")] {
        let draft = source.replacen("Item<i32>", suffix, 1);
        let caps = from_value(
            json!({"textDocument":{"completion":{"completionItem":{"snippetSupport":snippets}}}}),
        )
        .unwrap();
        let mut client =
            TestLspClient::start_with_capabilities(&scratch.0, &[&root], Hooks::default(), caps);
        client.open(&file, 1, source);
        let at = find_range(&draft, "x: T::").end;
        let target = client.definition(&file, at).unwrap();
        let keep = client
            .definition(&file, find_range(source, "keep:").start)
            .unwrap();
        client.change(&file, 2, &draft);
        let symbols = client
            .roundtrip::<DocumentSymbolRequest>(DocumentSymbolParams {
                text_document: TextDocumentIdentifier::new(file.clone()),
                work_done_progress_params: Default::default(),
                partial_result_params: Default::default(),
            })
            .unwrap();
        let Some(DocumentSymbolResponse::Nested(symbols)) = symbols else {
            panic!("{symbols:?}")
        };
        let shelf = symbols
            .iter()
            .find(|symbol| symbol.name == "Shelf")
            .unwrap();
        let fields = shelf.children.as_deref().unwrap_or_default();
        assert_eq!(
            fields
                .iter()
                .map(|field| (field.name.as_str(), field.selection_range))
                .collect::<Vec<_>>(),
            [
                ("x", find_range(&draft, "x")),
                ("keep", find_range(&draft, "keep"))
            ]
        );
        let result = client
            .roundtrip::<Completion>(CompletionParams {
                text_document_position: TextDocumentPositionParams::new(
                    TextDocumentIdentifier::new(file.clone()),
                    at,
                ),
                context: Some(CompletionContext {
                    trigger_kind: CompletionTriggerKind::TRIGGER_CHARACTER,
                    trigger_character: Some(":".into()),
                }),
                work_done_progress_params: Default::default(),
                partial_result_params: Default::default(),
            })
            .unwrap();
        let Some(CompletionResponse::List(list)) = result else {
            panic!("{result:?}")
        };
        let item = list
            .items
            .into_iter()
            .find(|item| item.label == "Item")
            .unwrap();
        check_primary(&item, snippets && suffix.is_empty(), "Item<$1>$0", "Item");
        let Some(CompletionTextEdit::Edit(edit)) = &item.text_edit else {
            unreachable!()
        };
        assert_eq!(edit.range, Range::new(at, at));
        let applied = apply_completion(&draft, item);
        let typed = if !suffix.is_empty() {
            applied
        } else if snippets {
            applied.replace("$1", "i32").replace("$0", "")
        } else {
            applied.replace("Item,", "Item<i32>,")
        };
        assert_eq!(typed, source);
        client.change(&file, 3, &typed);
        assert_eq!(client.definition(&file, at), Some(target));
        assert_eq!(
            client.definition(&file, find_range(&typed, "keep:").start),
            Some(keep)
        );
        client.shutdown();
    }
}

fn accept(
    client: &mut TestLspClient,
    file: &Uri,
    input: &str,
    anchor: &str,
    label: &str,
    snippet: &str,
    fill: [&str; 2],
) -> String {
    assert!(input.contains(anchor), "missing {anchor} in {input}");
    let at = find_range(input, anchor).end;
    let mut choices = items(client, file, at)
        .into_iter()
        .filter(|item| item.label == label);
    let mut item = choices
        .next()
        .unwrap_or_else(|| panic!("missing {label} after {anchor}"));
    assert!(choices.next().is_none(), "ambiguous {label}");
    check_primary(&item, !snippet.is_empty(), snippet, label);
    let Some(CompletionTextEdit::Edit(edit)) = &mut item.text_edit else {
        unreachable!()
    };
    assert_eq!(edit.range.end, at);
    edit.new_text = edit
        .new_text
        .replace("$1", fill[0])
        .replace("$2", fill[1])
        .replace("$0", "");
    apply_completion(input, item)
}

#[test]
fn imported_type_edits_resolve_after_entering_arguments() {
    let scratch = Scratch::new();
    let root = scratch.package("imports", SOURCE);
    let file = file_uri(&root.join("root.kgr"));
    for snippets in [true, false] {
        let caps = from_value(
            json!({"textDocument":{"completion":{"completionItem":{"snippetSupport":snippets}}}}),
        )
        .unwrap();
        let mut client =
            TestLspClient::start_with_capabilities(&scratch.0, &[&root], Hooks::default(), caps);
        client.open(&file, 1, SOURCE);
        let draft = SOURCE.replace("Twin<bool>", "Pi");
        client.change(&file, 2, &draft);
        let mut edited = accept(
            &mut client,
            &file,
            &draft,
            "renamed: Pi",
            "Pick",
            if snippets { "Pick<$1, $2>$0" } else { "" },
            ["bool", "i32"],
        );
        if !snippets {
            edited.insert_str(edited.find("Pick,").unwrap() + 4, "<bool, i32>");
        }
        assert_eq!(
            edited,
            SOURCE
                .replace("as Twin;", "as Twin;\nuse crate::data::Pick;")
                .replace("Twin<bool>", "Pick<bool, i32>")
        );
        client.change(&file, 3, &edited);
        let target = find_range(&edited, "Pick<X").start;
        for site in ["Pick;", "Pick<bool"] {
            let selected = client
                .definition(&file, find_range(&edited, site).start)
                .unwrap();
            assert_eq!(selected.uri, file);
            assert_eq!(selected.range.start, target);
        }
        let draft = SOURCE.replace("Vec<Option<i32>>", "Ve /* keep */ <Option<i32>>");
        client.change(&file, 4, &draft);
        let edited = accept(&mut client, &file, &draft, "items: Ve", "Vec", "", ["", ""]);
        assert_eq!(edited, SOURCE.replace("Vec<", "Vec /* keep */ <"));

        let draft = SOURCE
            .replace("struct Bag {", "struct Bag<Pick> {")
            .replace("Twin<bool>", "Pi")
            .replace("bag: Bag)", "bag: Bag<bool>)");
        client.change(&file, 5, &draft);
        let at = find_range(&draft, "renamed: Pi").end;
        let qualified = items(&mut client, &file, at)
            .into_iter()
            .find(|item| item.detail.as_deref() == Some("crate::data::Pick"))
            .unwrap();
        assert!(qualified.additional_text_edits.is_none());
        check_primary(
            &qualified,
            snippets,
            "crate::data::Pick<$1, $2>$0",
            "crate::data::Pick",
        );
        let applied = apply_completion(&draft, qualified);
        let typed = if snippets {
            applied
                .replace("$1", "bool")
                .replace("$2", "i32")
                .replace("$0", "")
        } else {
            applied.replace("::Pick,", "::Pick<bool, i32>,")
        };
        assert_eq!(
            typed,
            draft.replace("renamed: Pi,", "renamed: crate::data::Pick<bool, i32>,")
        );
        client.change(&file, 6, &typed);
        let target = client
            .definition(&file, find_range(&typed, "Pick<bool").start)
            .unwrap();
        assert_eq!(target.range.start, find_range(&typed, "Pick<X").start);
        client.shutdown();
    }
}

#[test]
fn field_edits_compose_with_type_applications_and_existing_arguments() {
    let scratch = Scratch::new();
    let root = scratch.package("applications", SOURCE);
    let file = file_uri(&root.join("root.kgr"));
    let capabilities = from_value(
        json!({"textDocument":{"completion":{"completionItem":{"snippetSupport":true}}}}),
    )
    .unwrap();
    let mut client = TestLspClient::start_with_capabilities(
        &scratch.0,
        &[&root],
        Hooks::default(),
        capabilities,
    );
    client.open(&file, 1, SOURCE);
    let anchors = [
        "Vec<",
        "Option<",
        "Result<",
        "Twin<",
        "Pair<data",
        "Twice<bool>",
        "last.left",
    ];
    let targets = anchors.map(|needle| {
        client
            .definition(&file, find_range(SOURCE, needle).start)
            .unwrap()
    });
    let mut draft = SOURCE
        .replace("val items: Vec<Option<i32>>,", "va")
        .replace("Twin<bool>", "Tw")
        .replace("Pair<data::Twice<bool>, i32>", "Pa");
    for (version, anchor, label, template, fill) in [
        (2, "Bag {\n    va", "val", "val $1: $2,$0", ["items", "Ve"]),
        (3, "items: Ve", "Vec", "Vec<$1>$0", ["", ""]),
        (5, "Vec<Op", "Option", "Option<$1>$0", ["i32", ""]),
        (6, "i32>>,\n    va", "var", "var $1: $2$0", ["result", "Re"]),
        (
            7,
            "result: Re",
            "Result",
            "Result<$1, $2>$0",
            ["i32", "bool"],
        ),
        (8, "renamed: Tw", "Twin", "Twin<$1>$0", ["bool", ""]),
        (
            9,
            "nested: data::Pa",
            "Pair",
            "Pair<$1, $2>$0",
            ["data::Tw", "i32"],
        ),
        (10, "Pair<data::Tw", "Twice", "Twice<$1>$0", ["bool", ""]),
    ] {
        if label == "Option" {
            client.change(&file, 4, &draft);
            let inside = find_range(&draft, "items: Vec<").end;
            let nested = items(&mut client, &file, inside);
            check_primary(
                nested.iter().find(|item| item.label == "Option").unwrap(),
                true,
                "Option<$1>$0",
                "",
            );
            draft.insert_str(draft.find("Vec<>").unwrap() + 4, "Op");
            client.notify::<DidChangeConfiguration>(DidChangeConfigurationParams {
                settings: json!({"kagari":{"completion":{"callableSnippets":"none"}}}),
            });
        }
        if label == "var" {
            draft = draft.replace("var result: Result<i32, bool>", "va");
        }
        client.change(&file, version, &draft);
        draft = accept(&mut client, &file, &draft, anchor, label, template, fill);
    }
    assert_eq!(draft, SOURCE);
    client.change(&file, 11, &draft);
    for (needle, target) in anchors.into_iter().zip(targets) {
        assert_eq!(
            client.definition(&file, find_range(&draft, needle).start),
            Some(target),
            "{needle}"
        );
    }
    client.shutdown();
}

#[test]
fn control_flow_edits_bind_the_new_names_without_changing_the_next_call() {
    let expected = include_str!("../../../../tests/fixtures/lsp/completion-control-flow.kgr");
    let scratch = Scratch::new();
    let root = scratch.package("flow", expected);
    let file = file_uri(&root.join("root.kgr"));
    let caps = from_value(
        json!({"textDocument":{"completion":{"completionItem":{"snippetSupport":true}}}}),
    )
    .unwrap();
    let mut client =
        TestLspClient::start_with_capabilities(&scratch.0, &[&root], Hooks::default(), caps);
    client.open(&file, 1, expected);
    let targets = ["ready {", "count);", "number);", "next);", "visit(next)"].map(|site| {
        (
            site,
            client
                .definition(&file, find_range(expected, site).start)
                .unwrap(),
        )
    });
    let mut text = expected.to_owned();
    let start = text.find("var count").unwrap();
    text.replace_range(start..text.find("visit(next)").unwrap(), "");
    for (version, head, label, first, second, exit) in [
        (2, "va;", "var", "count", "1", ""),
        (
            3,
            "wh",
            "while",
            "ready",
            "",
            "visit(count);\n        break;",
        ),
        (4, "val next = i;", "if else", "ready", "count", "0"),
        (5, "ma", "match", "next", "number", "visit(number);"),
        (6, "lo", "loop", "", "", "break;"),
    ] {
        text.insert_str(text.find("visit(next)").unwrap(), &format!("{head}\n    "));
        client.change(&file, version, &text);
        let at = find_range(&text, &format!("    {}", head.trim_end_matches(';'))).end;
        let item = items(&mut client, &file, at)
            .into_iter()
            .find(|item| item.label == label)
            .unwrap_or_else(|| panic!("{text}"));
        assert_eq!(
            item.insert_text_format,
            Some(InsertTextFormat::SNIPPET),
            "{label}"
        );
        text = apply_completion(&text, item)
            .replace("$1", first)
            .replace("$2", second)
            .replace("$0", exit);
    }
    assert_eq!(text, expected);
    client.change(&file, 7, &text);
    for (site, target) in targets {
        assert_eq!(
            client.definition(&file, find_range(&text, site).start),
            Some(target)
        );
    }
    client.shutdown();
}
