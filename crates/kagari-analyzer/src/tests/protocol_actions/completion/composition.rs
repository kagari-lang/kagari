use super::{
    Hooks, Scratch, TestLspClient, apply_completion, check_primary, code_of, file_uri, find_range,
    from_value, items, json,
};
use lsp_server::ErrorCode;
use lsp_types::{
    CompletionContext, CompletionItem, CompletionItemKind, CompletionParams, CompletionResponse,
    CompletionTextEdit, CompletionTriggerKind, DiagnosticSeverity, DidChangeConfigurationParams,
    DocumentSymbolParams, DocumentSymbolResponse, HoverContents, HoverParams, InsertTextFormat,
    Location, MarkupContent, MarkupKind, Position, Range, SignatureHelpParams,
    TextDocumentIdentifier, TextDocumentPositionParams, Uri,
    notification::DidChangeConfiguration,
    request::{
        Completion, DocumentSymbolRequest, HoverRequest, ResolveCompletionItem,
        SignatureHelpRequest,
    },
};
use std::fs;

const SOURCE: &str = include_str!("../../../../tests/fixtures/lsp/completion-applications.kgr");

#[test]
fn unit_auto_import_preserves_arguments_and_expires_after_provider_edit() {
    let source = "mod api;\n\nfn build() -> api::Tag<i32> {\n    Ta::<i32>\n}\n";
    let provider = "pub value struct Tag<T>;\n";
    let scratch = Scratch::new();
    let root = scratch.package("units", source);
    fs::write(root.join("api.kgr"), provider).unwrap();
    let file = file_uri(&root.join("root.kgr"));
    let api = file_uri(&root.join("api.kgr"));
    let caps = from_value(
        json!({"textDocument":{"completion":{"completionItem":{"snippetSupport":true}}}}),
    )
    .unwrap();
    let mut client =
        TestLspClient::start_with_capabilities(&scratch.0, &[&root], Hooks::default(), caps);
    client.open(&api, 1, provider);
    client.open(&file, 1, source);
    let at = find_range(source, "    Ta").end;
    let tags = |client: &mut TestLspClient| {
        items(client, &file, at)
            .into_iter()
            .filter(|item| item.label == "Tag")
            .collect::<Vec<_>>()
    };
    let [first] = tags(&mut client).try_into().unwrap();
    check_primary(&first, false, "", "Tag");
    client.change(&api, 2, "pub value struct Tag<T> {}\n");
    assert!(tags(&mut client).is_empty());
    let error = client
        .roundtrip::<ResolveCompletionItem>(first)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::RequestFailed as i32);
    client.change(&api, 3, provider);
    let [current] = tags(&mut client).try_into().unwrap();
    let resolved = client.roundtrip::<ResolveCompletionItem>(current).unwrap();
    let edited = apply_completion(source, resolved);
    assert!(edited.contains("use crate::api::Tag;"), "{edited}");
    assert!(edited.contains("    Tag::<i32>\n"), "{edited}");
    client.change(&file, 2, &edited);
    let declaration = Location::new(api, find_range(provider, "Tag"));
    for marker in ["Tag;", "Tag::<i32>"] {
        assert_eq!(
            client.definition(&file, find_range(&edited, marker).start),
            Some(declaration.clone())
        );
    }
    client.shutdown();
}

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
        let item = triggered_items(&mut client, &file, at, ":")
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

pub(super) fn triggered_items(
    client: &mut TestLspClient,
    file: &Uri,
    at: Position,
    trigger: &str,
) -> Vec<CompletionItem> {
    let result = client
        .roundtrip::<Completion>(CompletionParams {
            text_document_position: TextDocumentPositionParams::new(
                TextDocumentIdentifier::new(file.clone()),
                at,
            ),
            context: Some(CompletionContext {
                trigger_kind: CompletionTriggerKind::TRIGGER_CHARACTER,
                trigger_character: Some(trigger.into()),
            }),
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        })
        .unwrap();
    let Some(CompletionResponse::List(list)) = result else {
        panic!("{result:?}")
    };
    list.items
}

#[test]
fn range_fields_and_hover_recover_after_missing_inclusive_ends() {
    let source = include_str!("../../../../tests/fixtures/lsp/completion-ranges.kgr");
    let draft = source.replace("..='😁'", "..=").replace("..=7u8", "..=");
    let scratch = Scratch::new();
    let root = scratch.package("ranges", source);
    let file = file_uri(&root.join("root.kgr"));
    let mut client = TestLspClient::start(&scratch.0, &[&root], Hooks::default());
    client.open(&file, 1, &draft);

    let diagnostics = client.wait_diagnostics(&file, 1).diagnostics;
    let errors = diagnostics
        .iter()
        .filter(|d| d.severity == Some(DiagnosticSeverity::ERROR))
        .collect::<Vec<_>>();
    assert_eq!(errors.len(), 2, "{diagnostics:?}");
    // The parser points at the next token; the first emoji occupies two UTF-16 units.
    for (error, (line, column)) in errors.iter().zip([(1, 24), (2, 19)]) {
        assert!(code_of(error, "E0012"), "{error:?}");
        assert_eq!(
            error.range,
            Range::new(Position::new(line, column), Position::new(line, column + 1))
        );
    }

    let check_hover = |client: &mut TestLspClient, text: &str, binding: &str, ty: &str| {
        let range = find_range(text, binding);
        let hover = client
            .roundtrip::<HoverRequest>(HoverParams {
                text_document_position_params: TextDocumentPositionParams::new(
                    TextDocumentIdentifier::new(file.clone()),
                    range.start,
                ),
                work_done_progress_params: Default::default(),
            })
            .unwrap()
            .expect("range binding hover");
        assert_eq!(hover.range, Some(range));
        assert_eq!(
            hover.contents,
            HoverContents::Markup(MarkupContent {
                kind: MarkupKind::Markdown,
                value: format!("```kgr\n{binding}: {ty}\n```"),
            })
        );
    };
    check_hover(&mut client, &draft, "suffix", "RangeFrom<String>");
    check_hover(&mut client, &draft, "whole", "RangeFull");

    client.change(&file, 2, source);
    let repaired = client.wait_publication(|p| p.uri == file && p.version == Some(2));
    assert!(repaired.diagnostics.is_empty(), "{repaired:?}");
    check_hover(&mut client, source, "closed", "RangeInclusive<char>");
    check_hover(&mut client, source, "prefix", "RangeToInclusive<u8>");
    check_hover(&mut client, source, "words", "Range<String>");
    check_hover(&mut client, source, "limit", "RangeTo<i32>");

    // At `closed.¦end` the untouched word belongs to the right of the cursor.
    for (receiver, ty, expected) in [
        ("closed.", "char", &["end", "start"][..]),
        ("prefix.", "u8", &["end"]),
        ("suffix.", "String", &["start"]),
    ] {
        let at = find_range(source, receiver).end;
        let list = triggered_items(&mut client, &file, at, ".");
        let mut labels = Vec::new();
        for item in list
            .iter()
            .filter(|i| i.kind == Some(CompletionItemKind::FIELD))
        {
            assert_eq!(item.detail.as_deref(), Some(ty), "{item:?}");
            let Some(CompletionTextEdit::Edit(edit)) = &item.text_edit else {
                panic!("missing field edit: {item:?}")
            };
            assert_eq!(edit.range, Range::new(at, at));
            assert_eq!(edit.new_text, item.label);
            labels.push(item.label.as_str());
        }
        labels.sort_unstable();
        assert_eq!(labels, expected, "{receiver}");
    }

    // A nonempty prefix at `closed.e¦nd` owns the entire field name.
    let cursor = find_range(source, "closed.e").end;
    let end = items(&mut client, &file, cursor)
        .into_iter()
        .find(|item| item.kind == Some(CompletionItemKind::FIELD) && item.label == "end")
        .expect("end field after a typed prefix");
    let Some(CompletionTextEdit::Edit(edit)) = end.text_edit else {
        panic!("missing field replacement")
    };
    assert_eq!(
        edit.range,
        Range::new(
            find_range(source, "closed.").end,
            find_range(source, "closed.end").end
        )
    );
    assert_eq!(edit.new_text, "end");
    client.shutdown();
}

#[test]
fn initial_dot_and_typed_prefix_insert_the_same_call_before_another_call() {
    let source = include_str!("../../../../tests/fixtures/lsp/completion-iterator.kgr");
    let scratch = Scratch::new();
    let root = scratch.package("iterator", source);
    let file = file_uri(&root.join("root.kgr"));
    let caps = from_value(
        json!({"textDocument":{"completion":{"completionItem":{"snippetSupport":true}}}}),
    )
    .unwrap();
    let mut client =
        TestLspClient::start_with_capabilities(&scratch.0, &[&root], Hooks::default(), caps);
    let draft = source.replace("for_each(visit);", "");
    client.open(&file, 1, &draft);
    let dot = find_range(&draft, "v.iter().").end;
    let select = |items: Vec<CompletionItem>, end| {
        let mut choices = items.into_iter().filter(|item| item.label == "for_each");
        let item = choices.next().unwrap();
        assert!(choices.next().is_none());
        check_primary(&item, true, "for_each($1)$0", "for_each");
        let Some(CompletionTextEdit::Edit(edit)) = &item.text_edit else {
            unreachable!()
        };
        assert_eq!(edit.range, Range::new(dot, end));
        item
    };
    let initial = select(triggered_items(&mut client, &file, dot, "."), dot);
    let typed = source.replace("for_each(visit);", "for");
    client.change(&file, 2, &typed);
    let end = find_range(&typed, "v.iter().for").end;
    let refreshed = select(items(&mut client, &file, end), end);
    let accepted = apply_completion(&draft, initial);
    assert_eq!(accepted, apply_completion(&typed, refreshed));
    let applied = accepted.replace("$1", "visit").replace("$0", ";");
    assert_eq!(applied, source);
    client.change(&file, 3, &applied);
    let target = client
        .definition(&file, find_range(source, "visit(n").start)
        .unwrap();
    for site in ["visit);", "visit(42)"] {
        assert_eq!(
            client.definition(&file, find_range(&applied, site).start),
            Some(target.clone())
        );
    }
    client.shutdown();
}

#[test]
fn initial_path_and_typed_prefix_insert_the_same_constructor_before_a_method_call() {
    let source = include_str!("../../../../tests/fixtures/lsp/presentation-partial-map.kgr")
        .replace("    m.get(1);\n", "")
        .replace("    m;", "    val sentinel: bool = 1;");
    let scratch = Scratch::new();
    let root = scratch.package("constructor", &source);
    let file = file_uri(&root.join("root.kgr"));
    let caps = from_value(
        json!({"textDocument":{"completion":{"completionItem":{"snippetSupport":true}}}}),
    )
    .unwrap();
    let mut client =
        TestLspClient::start_with_capabilities(&scratch.0, &[&root], Hooks::default(), caps);
    let draft = source.replace("new();", "");
    let typed = source.replace("new();", "n");
    let at = find_range(&draft, "HashMap::").end;
    let select = |items: Vec<CompletionItem>, end| {
        let mut choices = items.into_iter().filter(|item| item.label == "new");
        let item = choices.next().unwrap();
        assert!(choices.next().is_none());
        check_primary(&item, true, "new()$0", "new");
        assert_eq!(item.detail.as_deref(), Some("fn() -> HashMap<K, V>"));
        let Some(CompletionTextEdit::Edit(edit)) = &item.text_edit else {
            unreachable!()
        };
        assert_eq!(edit.range, Range::new(at, end));
        item
    };
    client.open(&file, 1, &draft);
    let initial = select(triggered_items(&mut client, &file, at, ":"), at);
    client.change(&file, 2, &typed);
    let end = find_range(&typed, "HashMap::n").end;
    let refreshed = select(items(&mut client, &file, end), end);
    let accepted = apply_completion(&draft, initial);
    assert_eq!(accepted, apply_completion(&typed, refreshed));
    let applied = accepted.replace("$0", ";");
    assert_eq!(applied, source);
    client.change(&file, 3, &applied);
    let binding = client
        .definition(&file, find_range(&applied, "m.insert").start)
        .unwrap();
    assert_eq!(binding.range.start, find_range(&applied, "m =").start);
    // Keep one independent error so the publication cannot be an empty clear.
    let checked = client.wait_diagnostics(&file, 3);
    let errors = checked
        .diagnostics
        .iter()
        .filter(|d| d.severity == Some(DiagnosticSeverity::ERROR))
        .collect::<Vec<_>>();
    let sentinel = find_range(&applied, "sentinel").start.line;
    assert!(
        matches!(errors.as_slice(), [error] if code_of(error, "E0218") && error.range.start.line == sentinel),
        "{errors:?}"
    );
    client.change(&file, 4, &draft);
    let repeated = select(triggered_items(&mut client, &file, at, ":"), at);
    assert_eq!(accepted, apply_completion(&draft, repeated));
    client.shutdown();
}

#[test]
fn discover_constructor_then_supply_and_remove_the_first_insert() {
    let source = include_str!("../../../../tests/fixtures/lsp/presentation-partial-map.kgr");
    let scratch = Scratch::new();
    let root = scratch.package("progress", source);
    let file = file_uri(&root.join("root.kgr"));
    let caps = from_value(
        json!({"textDocument":{"completion":{"completionItem":{"snippetSupport":true}}}}),
    )
    .unwrap();
    let mut client =
        TestLspClient::start_with_capabilities(&scratch.0, &[&root], Hooks::default(), caps);
    let (_, body) = source.split_once("\n\n").unwrap();
    let (prefix, _) = body.split_once("HashMap::new()").unwrap();
    let draft = format!("{prefix}Ha;\n}}\n");
    client.open(&file, 1, &draft);
    let head = accept(
        &mut client,
        &file,
        &draft,
        "m = Ha",
        "HashMap",
        "",
        ["", ""],
    );
    assert!(head.starts_with("use std::collections::HashMap;"), "{head}");
    let path = head.replace("= HashMap;", "= HashMap::;");
    client.change(&file, 2, &path);
    let constructed = accept(
        &mut client,
        &file,
        &path,
        "HashMap::",
        "new",
        "new()$0",
        ["", ""],
    );
    let dot = constructed.replace("new();", "new();\n    m.;");
    let insert = |client: &mut TestLspClient, text: &str, detail: &str| {
        let at = find_range(text, "m.;").start;
        let at = Position::new(at.line, at.character + 2);
        let menu = triggered_items(client, &file, at, ".");
        let mut choices = menu.into_iter().filter(|item| item.label == "insert");
        let item = choices.next().unwrap_or_else(|| panic!("{text}"));
        assert!(choices.next().is_none());
        assert_eq!(item.detail.as_deref(), Some(detail));
        check_primary(&item, true, "insert($1)$0", "insert");
        item
    };
    client.change(&file, 3, &dot);
    let initial = insert(&mut client, &dot, "fn(key: K, value: V) -> Option<V>");
    let call = apply_completion(&dot, initial.clone()).replace("$0", "");
    for (version, input, slot, key) in [(4, "", 0, "K"), (5, "1, ", 1, "i32")] {
        let text = call.replace("$1", input);
        client.change(&file, version, &text);
        let cursor = find_range(&text, &format!("insert({input}")).end;
        let help = client
            .roundtrip::<SignatureHelpRequest>(SignatureHelpParams {
                text_document_position_params: TextDocumentPositionParams::new(
                    TextDocumentIdentifier::new(file.clone()),
                    cursor,
                ),
                work_done_progress_params: Default::default(),
                context: None,
            })
            .unwrap()
            .unwrap_or_else(|| panic!("missing signature in {text}"));
        assert_eq!(help.active_parameter, Some(slot));
        assert_eq!(
            help.signatures[0].label,
            format!("fn insert(key: {key}, value: V) -> Option<V>")
        );
    }
    let partial = dot.replace("m.;", "m.get(1);\n    m.;");
    client.change(&file, 6, &partial);
    let item = insert(&mut client, &partial, "fn(key: i32, value: V) -> Option<V>");
    let edited = apply_completion(&partial, item)
        .replace("$1", "1, true")
        .replace("$0", "");
    let complete = edited.replace("insert(1, true);", "insert(1, true);\n    m.;");
    client.change(&file, 7, &complete);
    insert(
        &mut client,
        &complete,
        "fn(key: i32, value: bool) -> Option<bool>",
    );
    let target = client
        .definition(&file, find_range(&complete, "insert(").start)
        .unwrap();
    assert_ne!(target.uri, file);
    client.change(&file, 8, &dot);
    let again = insert(&mut client, &dot, "fn(key: K, value: V) -> Option<V>");
    assert_eq!(again.text_edit, initial.text_edit);
    client.shutdown();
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

#[test]
fn pattern_templates_bind_the_new_name_in_the_success_scope() {
    let scratch = Scratch::new();
    let root = scratch.package("patterns", "");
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
    client.open(&file, 1, "");
    for (version, prefix, label, template, body, suffix) in [
        (
            2,
            "if",
            "if val",
            "if val $1 = $2 {\r\n        $0\r\n    }",
            "use_it(n);",
            "",
        ),
        (
            4,
            "wh",
            "while val",
            "while val $1 = $2 {\r\n        $0\r\n    }",
            "use_it(n); break;",
            "",
        ),
        (
            6,
            "va",
            "val else",
            "val $1 = $2 else {\r\n        $0\r\n    }",
            "return;",
            ";\r\n    use_it(n);",
        ),
    ] {
        let input = format!(
            "fn use_it(x: i32) {{}}\r\nfn f(input: Option<i32>) {{\r\n    {prefix}{suffix}\r\n}}"
        );
        client.change(&file, version, &input);
        let mut item = items(&mut client, &file, Position::new(2, 6))
            .into_iter()
            .find(|item| item.label == label)
            .unwrap_or_else(|| panic!("{label}: {input}"));
        check_primary(&item, true, template, "");
        let Some(CompletionTextEdit::Edit(edit)) = &mut item.text_edit else {
            unreachable!()
        };
        edit.new_text = edit
            .new_text
            .replace("$1", "Some(n)")
            .replace("$2", "input")
            .replace("$0", body);
        let edited = apply_completion(&input, item);
        assert!(!edited.contains(";;"), "{edited}");
        client.change(&file, version + 1, &edited);
        let checked = client.wait_publication(|p| p.uri == file && p.version == Some(version + 1));
        assert!(
            checked
                .diagnostics
                .iter()
                .all(|d| d.severity != Some(DiagnosticSeverity::ERROR)),
            "{edited}: {checked:?}"
        );
        let start = find_range(&edited, "Some(").end;
        assert_eq!(
            client.definition(&file, find_range(&edited, "n);").start),
            Some(Location::new(
                file.clone(),
                Range::new(start, Position::new(start.line, start.character + 1))
            )),
            "{edited}"
        );
    }
    client.shutdown();
}
