//! Exercise each rewrite as a client: apply both edits, accept the default stops,
//! then send the resulting document through the normal diagnostics pipeline.

use super::{
    Scratch, apply_completion, check_primary, find_range, items, open, recheck, split,
    triggered_items, unique,
};
use lsp_types::{CompletionItemKind, InsertTextMode, request::ResolveCompletionItem};
use rstest::rstest;

const SOURCE: &str = include_str!("../../../../../tests/fixtures/lsp/postfix-wire-operations.kgr");

fn accept(text: &str, operand: &str, keyword: &str, snippet: &str) {
    accept_prefix(text, operand, keyword, keyword, snippet);
}

fn accept_prefix(text: &str, operand: &str, prefix: &str, keyword: &str, snippet: &str) {
    let scratch = Scratch::new();
    let (mut client, file) = open(&scratch, text, true, InsertTextMode::AS_IS);
    let anchor = format!("{operand}.{prefix}");
    let end = find_range(text, &anchor).end;
    let menu = if prefix.is_empty() {
        triggered_items(&mut client, &file, end, ".")
    } else {
        items(&mut client, &file, end)
    };
    let mut candidates = menu.iter().filter(|item| {
        item.kind == Some(CompletionItemKind::SNIPPET)
            && item.filter_text.as_deref() == Some(keyword)
    });
    let item = candidates
        .next()
        .unwrap_or_else(|| panic!("missing rewrite for {anchor}"));
    assert!(
        candidates.next().is_none(),
        "duplicate rewrite for {anchor}"
    );
    let delete = find_range(text, &format!("{operand}."));
    split(item, delete, end, snippet);
    let resolved = client
        .roundtrip::<ResolveCompletionItem>(item.clone())
        .unwrap();
    assert_eq!(resolved.text_edit, item.text_edit);
    assert_eq!(resolved.additional_text_edits, item.additional_text_edits);

    // `bool.not` is also a real method. Selecting it must keep the receiver.
    let competing = match (operand, keyword) {
        (_, "not") => Some(("not", "not()$0")),
        ("values.iter()", "for") => Some(("for_each", "for_each($1)$0")),
        _ => None,
    };
    if let Some((name, call)) = competing {
        let method = menu
            .iter()
            .find(|i| i.label == name && i.kind == Some(CompletionItemKind::METHOD))
            .unwrap();
        assert!(method.sort_text.as_ref().unwrap() < item.sort_text.as_ref().unwrap());
        assert!(method.additional_text_edits.is_none());
        check_primary(method, true, call, "");
        assert_eq!(
            apply_completion(text, method.clone()),
            text.replace(&anchor, &format!("{operand}.{call}"))
        );
    }

    let applied = apply_completion(text, item.clone());
    assert_eq!(applied, text.replace(&anchor, snippet));
    let accepted = applied
        .replace("${1:extracted}", "extracted")
        .replace("${1:extracted2}", "extracted2")
        .replace("$0", "");
    let checked = format!("{accepted}\nfn control() {{ val sentinel: bool = 1; }}\n");
    recheck(&mut client, &file, &checked);
    client.shutdown();
}

#[rstest]
#[case::statement("visit(n);", "test(n).not;", "test(n)", "!test(n)$0")]
#[case::unit_tail("visit(42);", "(n > 0).not", "(n > 0)", "!(n > 0);$0")]
fn not_preserves_the_operand_and_competes_with_the_real_method(
    #[case] original: &str,
    #[case] draft: &str,
    #[case] operand: &str,
    #[case] snippet: &str,
) {
    let text = SOURCE.replace(original, draft);
    accept(&text, operand, "not", snippet);
}

#[rstest]
#[case::condition("if ready. {}", "")]
#[case::initializer("val disabled = ready.;", "")]
#[case::argument("consume(ready.);", "")]
#[case::partial("consume(ready.no);", "no")]
#[case::returned("return ready.not;", "not")]
#[case::tail("ready.not", "not")]
fn not_in_value_position_never_adds_a_semicolon(#[case] draft: &str, #[case] prefix: &str) {
    let text = if draft.ends_with("not") || draft.starts_with("return") {
        format!("{SOURCE}\nfn disabled(ready: bool) -> bool {{ {draft} }}")
    } else {
        format!(
            "{}\nfn consume(x: bool) {{}}",
            SOURCE.replace("visit(n);", draft)
        )
    };
    accept_prefix(&text, "ready", prefix, "not", "!ready$0");
}

#[rstest]
#[case::immutable("val")]
#[case::mutable("var")]
fn bindings_keep_the_existing_semicolon_and_next_call(#[case] keyword: &str) {
    let text = SOURCE.replace("visit(n);", &format!("bump(n).{keyword};"));
    let snippet = format!("{keyword} ${{1:extracted}} = bump(n)$0");
    accept(&text, "bump(n)", keyword, &snippet);
}

#[rstest]
#[case::partial_if("ready", "i", "if", "if ready {\n        $0\n    }")]
#[case::branch("ready", "if", "if", "if ready {\n        $0\n    }")]
#[case::partial_loop("values", "fo", "for", "for _ in values {\n        $0\n    }")]
#[case::loop_body("values", "for", "for", "for _ in values {\n        $0\n    }")]
#[case::immutable("bump(n)", "val", "val", "val ${1:extracted} = bump(n);$0")]
#[case::mutable("bump(n)", "var", "var", "var ${1:extracted} = bump(n);$0")]
#[case::negation("ready", "not", "not", "!ready;$0")]
fn before_next_statement_preserves_the_gap_and_call(
    #[case] operand: &str,
    #[case] prefix: &str,
    #[case] label: &str,
    #[case] snippet: &str,
) {
    let text = SOURCE.replace("visit(n);", &format!("{operand}.{prefix} // keep"));
    accept_prefix(&text, operand, prefix, label, snippet);
}

#[test]
fn collection_binding_keeps_the_checked_literal() {
    let text = SOURCE.replace("visit(n);", "Vec::[n, 2].val;");
    accept(
        &text,
        "Vec::[n, 2]",
        "val",
        "val ${1:extracted} = Vec::[n, 2]$0",
    );
}

#[test]
fn real_field_outranks_val_and_survives_typing_past_the_keyword() {
    let scratch = Scratch::new();
    let (mut client, file) = open(&scratch, SOURCE, true, InsertTextMode::AS_IS);
    for (version, suffix) in [(2, ""), (3, "val"), (4, "valu")] {
        let text = SOURCE.replace("reading.value", &format!("reading.{suffix}"));
        client.change(&file, version, &text);
        let end = find_range(&text, &format!("reading.{suffix}")).end;
        let menu = if suffix.is_empty() {
            triggered_items(&mut client, &file, end, ".")
        } else {
            items(&mut client, &file, end)
        };
        let field = unique(&menu, "value");
        assert_eq!(field.kind, Some(CompletionItemKind::FIELD));
        check_primary(field, false, "", "value");
        assert_eq!(apply_completion(&text, field.clone()), SOURCE);
        if suffix == "valu" {
            assert!(!menu.iter().any(|i| i.label == "val"));
        } else {
            let binding = unique(&menu, "val");
            assert!(field.sort_text.as_ref().unwrap() < binding.sort_text.as_ref().unwrap());
            split(
                binding,
                find_range(&text, "reading."),
                end,
                "val ${1:extracted} = reading$0",
            );
        }
    }
    client.shutdown();
}

#[test]
fn binding_in_a_unit_tail_avoids_a_parameter_and_a_visible_constructor() {
    let text = SOURCE
        .replace("fn run(", "struct extracted1;\n\nfn run(")
        .replace("ready: bool", "extracted: bool")
        .replace("visit(42);", "bump(n).var");
    accept(&text, "bump(n)", "var", "var ${1:extracted2} = bump(n);$0");
}

#[rstest]
#[case::statement("bump(n).return;", "return bump(n)$0")]
#[case::tail("bump(n).return", "return bump(n);$0")]
fn return_owns_only_the_direct_function_exit(#[case] draft: &str, #[case] snippet: &str) {
    let text = SOURCE.replace("    bump(n)\n", &format!("    {draft}\n"));
    accept(&text, "bump(n)", "return", snippet);
}

#[rstest]
#[case::collection("values")]
#[case::literal("Vec::[n, 2]")]
#[case::iterable_cursor("values.iter()")]
#[case::bounded("(0i32..4)")]
#[case::inclusive("(1u64..=4)")]
fn for_traverses_the_written_source_once(#[case] operand: &str) {
    let text = SOURCE.replace("visit(n);", &format!("{operand}.for;"));
    let snippet = format!("for _ in {operand} {{\n        $0\n    }}");
    accept(&text, operand, "for", &snippet);
}

#[test]
fn invalid_operands_and_non_iterables_never_get_a_rewrite() {
    let scratch = Scratch::new();
    let (mut client, file) = open(&scratch, SOURCE, true, InsertTextMode::AS_IS);
    for (version, (original, draft, keyword)) in (2..).zip([
        ("visit(n)", "n.not", "not"),
        ("visit(n)", "test(false).not", "not"),
        ("visit(n)", "!ready.not", "not"),
        ("visit(n)", "n + n.val", "val"),
        ("visit(n)", "bump(false).var", "var"),
        ("visit(n)", "val x = n.val", "val"),
        ("visit(n)", "0..n.for", "for"),
        ("visit(n)", "(0i32..).for", "for"),
        ("visit(n)", "(..4i32).for", "for"),
        ("visit(n)", "(..).for", "for"),
        ("visit(n)", "('a'..'z').for", "for"),
        ("visit(n)", "cursor.for", "for"),
        ("open.len()", "open.for", "for"),
        ("boxed.next()", "boxed.for", "for"),
        ("visit(n)", "values.iter().for_", "for"),
    ]) {
        let text = SOURCE.replace(original, draft);
        client.change(&file, version, &text);
        let menu = items(&mut client, &file, find_range(&text, draft).end);
        assert!(
            !menu
                .iter()
                .any(|i| i.kind == Some(CompletionItemKind::SNIPPET)
                    && (i.label == keyword || i.filter_text.as_deref() == Some(keyword))),
            "{draft}"
        );
        if matches!(draft, "cursor.for" | "values.iter().for_") {
            let method = unique(&menu, "for_each");
            assert_eq!(method.kind, Some(CompletionItemKind::METHOD));
            check_primary(method, true, "for_each($1)$0", "");
        }
    }
    client.shutdown();
}

#[test]
fn return_declines_incompatible_async_nested_and_nonfinal_sites() {
    let scratch = Scratch::new();
    let (mut client, file) = open(&scratch, SOURCE, true, InsertTextMode::AS_IS);
    for (version, (head, body)) in (2..).zip([
        ("fn", "true.return"),
        ("async fn", "n.return"),
        ("fn", "if n > 0 { n.return } else { 0 }"),
        ("fn", "n.return; bump(n)"),
        ("fn", "val f = || { n.return }; f()"),
    ]) {
        let text = SOURCE
            .replace("fn finish", &format!("{head} finish"))
            .replace("    bump(n)\n", &format!("    {body}\n"));
        client.change(&file, version, &text);
        let menu = items(&mut client, &file, find_range(&text, ".return").end);
        assert!(!menu.iter().any(|i| i.label == "return"), "{head}: {body}");
    }
    client.shutdown();
}
