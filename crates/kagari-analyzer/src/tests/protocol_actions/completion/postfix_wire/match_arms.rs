//! Accept the actual `.match` edits, including the receiver deletion, before rechecking.

use super::{
    Scratch, TestLspClient, apply_completion, code_of, find_range, items, open, recheck, split,
    unique,
};
use lsp_types::{
    DiagnosticSeverity, InsertTextMode, Location, Range, Uri, request::ResolveCompletionItem,
};
use rstest::rstest;

const SOURCE: &str = include_str!("../../../../../tests/fixtures/lsp/postfix-wire-match.kgr");

fn apply_match(
    client: &mut TestLspClient,
    file: &Uri,
    text: &str,
    operand: &str,
    snippet: &str,
) -> String {
    let delete = find_range(text, &format!("{operand}."));
    let end = find_range(text, &format!("{operand}.match")).end;
    let menu = items(client, file, end);
    let item = unique(&menu, "match");
    split(item, delete, end, snippet);
    let resolved = client
        .roundtrip::<ResolveCompletionItem>(item.clone())
        .unwrap();
    assert_eq!(resolved.text_edit, item.text_edit);
    assert_eq!(resolved.additional_text_edits, item.additional_text_edits);
    apply_completion(text, item.clone())
}

#[rstest]
#[case::prelude("", "todo()", ";")]
#[case::before_call("", "todo()", "")]
#[case::shadowed(", todo: bool", "core::panic::todo()", ";")]
fn match_expands_all_payload_shapes_and_rechecks_the_applied_document(
    #[case] parameter: &str,
    #[case] call: &str,
    #[case] terminator: &str,
) {
    let source = SOURCE.replace(
        "fn run(code: i32)",
        &format!("fn run(code: i32{parameter})"),
    );
    let draft = source.replace("fetch(code);", &format!("fetch(code).match{terminator}"));
    let scratch = Scratch::new();
    let (mut client, file) = open(&scratch, &draft, true, InsertTextMode::AS_IS);
    let expected = format!(
        "match fetch(code) {{\n        Event::Ready => {call},\n        Event::Data(..) => {call},\n        Event::Error {{ .. }} => {call},\n    }}"
    );
    // The named pattern is a literal snippet segment, not the generated block terminator.
    let snippet = format!("{}$0", expected.replace("{ .. }", r"{ .. \}"));
    let applied = apply_match(&mut client, &file, &draft, "fetch(code)", &snippet);
    let expanded = applied.replace("$0", "").replace(r"\}", "}");
    assert_eq!(
        expanded,
        source.replace("fetch(code);", &format!("{expected}{terminator}"))
    );
    let checked = format!("{expanded}\nfn control() {{ val sentinel: bool = 1; }}\n");
    recheck(&mut client, &file, &checked);
    for (name, pattern) in [
        ("Ready", "Ready =>"),
        ("Data", "Data(..)"),
        ("Error", "Error { .. }"),
    ] {
        let position = find_range(&checked, pattern).start;
        assert_eq!(
            client.definition(&file, position),
            Some(Location::new(file.clone(), find_range(&checked, name)))
        );
    }
    client.shutdown();
}

#[test]
fn oversized_enum_match_falls_back_to_one_empty_body_not_a_partial_or_wildcard_match() {
    let variants = (0..2048)
        .map(|i| format!("V{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let text =
        format!("enum Huge {{ {variants} }}\n\nfn run(input: Huge) {{\n    input.match;\n}}\n");
    let scratch = Scratch::new();
    let (mut client, file) = open(&scratch, &text, true, InsertTextMode::AS_IS);
    let applied = apply_match(&mut client, &file, &text, "input", "match input { $0 }");
    assert_eq!(applied, text.replace("input.match", "match input { $0 }"));

    // An untouched stop must still diagnose exhaustiveness on the original scrutinee.
    let expanded = applied.replace("$0", "");
    client.change(&file, 2, &expanded);
    let publication = client.wait_diagnostics(&file, 2);
    let errors = publication
        .diagnostics
        .iter()
        .filter(|d| d.severity == Some(DiagnosticSeverity::ERROR))
        .collect::<Vec<_>>();
    let scrutinee = Range::new(
        find_range(&expanded, "match ").end,
        find_range(&expanded, "match input").end,
    );
    assert!(
        matches!(errors.as_slice(), [error] if code_of(error, "E0301") && error.range == scrutinee),
        "{errors:?}"
    );
    client.shutdown();
}
