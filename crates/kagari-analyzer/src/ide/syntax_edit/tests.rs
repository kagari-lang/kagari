use super::{Direction, Edit, join_lines, move_item};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_source::source::SourceFile;
use kagari_syntax::{
    ast::{borrow::AstNode, module::ModuleSyntax},
    parser::{ParseOptions, parse},
};

const SOURCE: &str = include_str!("../../../tests/fixtures/lsp/syntax-edit.kgr");

fn marked(text: &str, needle: &str) -> Span {
    let start = text.find(needle).unwrap();
    Span::new(start, start + needle.len())
}

fn apply(text: &str, edit: Edit) -> (String, Span) {
    let (result, selection, _) = apply_and_parse(text, edit);
    (result, selection)
}

fn apply_and_parse(text: &str, edit: Edit) -> (String, Span, ModuleSyntax) {
    let mut result = text.to_owned();
    result.replace_range(edit.range.start..edit.range.end, &edit.replacement);
    let source = SourceFile::new("memory://edited.kgr", result.as_str());
    let parsed = parse(
        &source,
        ParseOptions::default(),
        &CancellationToken::default(),
    )
    .unwrap();
    assert!(parsed.diagnostics().is_empty(), "{result}");
    let start = edit.range.start;
    (
        result,
        Span::new(start + edit.selection.start, start + edit.selection.end),
        parsed.module(),
    )
}

fn join(text: &str, selection: Span) -> Option<Edit> {
    join_lines(
        &SourceFile::new("memory://join.kgr", text),
        selection,
        &CancellationToken::default(),
    )
    .unwrap()
}

fn movement(text: &str, selection: Span, direction: Direction) -> Option<Edit> {
    move_item(
        &SourceFile::new("memory://move.kgr", text),
        selection,
        direction,
        &CancellationToken::default(),
    )
    .unwrap()
}

#[test]
fn joins_only_whitespace_preserving_singleton_and_tail() {
    let source = SOURCE.replace("(1,)", "(\n        1,\n    )");
    let span = marked(&source, "(\n        1,\n    )");
    let (result, caret) = apply(&source, join(&source, span).unwrap());
    assert_eq!(result, SOURCE);
    assert_eq!(caret, Span::new(span.start + 1, span.start + 1));
    let span = marked(SOURCE, "val label");
    let (result, _) = apply(SOURCE, join(SOURCE, span).unwrap());
    assert_eq!(result, SOURCE.replace(";\n    (1,)", "; (1,)"));
    let span = marked(SOURCE, "(1,)");
    let (result, _) = apply(SOURCE, join(SOURCE, span).unwrap());
    assert_eq!(result, SOURCE.replace("(1,)\n}", "(1,) }"));
}

#[test]
fn protected_breaks_refuse_the_whole_selection() {
    for fragment in [
        "r#\"abc\ndef\"#",
        "\"abc\ndef\"",
        "\"abc{label}\ndef\"",
        "1 // trailing\n",
        "1 /* block\ncomment */",
        "1\n// next\n",
        "1\n/* next */",
        "1 +\n 2 // trailing\n + 3",
    ] {
        let text = SOURCE.replace("(1,)", fragment);
        assert!(join(&text, marked(&text, fragment)).is_none(), "{fragment}");
    }
    for marker in ["//!", "///"] {
        assert!(join(SOURCE, marked(SOURCE, marker)).is_none());
    }
    let eof = SOURCE.len();
    assert!(join(SOURCE, Span::new(eof, eof)).is_none());
}

#[test]
fn moves_whole_declarations_and_keeps_selection_in_both_directions() {
    for (needle, first, next, end) in [
        ("First 🦀", "/// First", "struct Marker", "enum Choice"),
        (
            "struct Marker",
            "struct Marker",
            "enum Choice",
            "impl Marker",
        ),
        ("enum Choice", "enum Choice", "impl Marker", "trait Pair"),
        ("impl Marker", "impl Marker", "trait Pair", "mod inner"),
        ("fn one", "    /// One", "    fn two", "\n}\n\ntrait"),
        ("fn left", "    fn left", "    fn right", "\n}\n\nmod"),
        ("fn alpha", "    fn alpha", "    fn beta", "\n}\n"),
    ] {
        let start = marked(SOURCE, first).start;
        let middle = marked(SOURCE, next).start;
        let stop = middle + SOURCE[middle..].find(end).unwrap();
        let second = SOURCE[middle..stop].trim_end();
        let before = &SOURCE[start..middle];
        let first = before.trim_end();
        let gap = &before[first.len()..];
        let mut expected = SOURCE.to_owned();
        expected.replace_range(
            start..middle + second.len(),
            &format!("{second}{gap}{first}"),
        );
        let selection = marked(SOURCE, needle);
        let edit =
            movement(SOURCE, selection, Direction::Down).unwrap_or_else(|| panic!("{needle}"));
        let (after, selected) = apply(SOURCE, edit);
        assert_eq!(after, expected, "{needle}");
        assert_eq!(selected, marked(&after, needle));
        let reverse = movement(&after, selected, Direction::Up).unwrap();
        assert_eq!(apply(&after, reverse), (SOURCE.to_owned(), selection));
    }
}

#[test]
fn moving_across_a_blank_line_preserves_documentation_ownership() {
    let text = include_str!("../../../tests/fixtures/lsp/syntax-edit-docs.kgr");
    let selection = marked(text, "fn a");
    let edit = movement(text, selection, Direction::Down).unwrap();
    let (after, selected, module) = apply_and_parse(text, edit);
    let mut items = module.items();
    let b = items.next().unwrap();
    let a = items.next().unwrap();
    assert_eq!(b.source_text(), "fn b() {}");
    assert_eq!(b.documentation(), "");
    assert_eq!(a.source_text(), "fn a() {}");
    assert_eq!(a.documentation(), "Docs for A.");
    assert_eq!(after, "fn b() {}\n/// Docs for A.\n\nfn a() {}\n");
    assert_eq!(selected, marked(&after, "fn a"));
    let reverse = movement(&after, marked(&after, "Docs for A."), Direction::Up).unwrap();
    assert_eq!(
        apply(&after, reverse),
        (text.to_owned(), marked(text, "Docs for A."))
    );
}

#[test]
fn shared_boundary_belongs_to_the_starting_item_but_a_line_end_does_not() {
    let text = include_str!("../../../tests/fixtures/lsp/syntax-edit-adjacent.kgr");
    let a = marked(text, "fn a() {}");
    let b = marked(text, "fn b() {}");
    for selection in [Span::new(b.start, b.start), b] {
        let (after, selected) = apply(text, movement(text, selection, Direction::Up).unwrap());
        assert_eq!(after, "fn p() {} fn b() {}fn a() {}\n");
        assert_eq!(
            selected,
            Span::new(a.start, a.start + (selection.end - selection.start))
        );
        assert!(movement(text, selection, Direction::Down).is_none());
    }
    assert!(movement(text, Span::new(a.start, b.end), Direction::Up).is_none());
    let lines = text.replace("}fn", "}\nfn");
    for (input, selection) in [(text, a), (lines.as_str(), Span::new(a.end, a.end))] {
        let (after, selected) = apply(input, movement(input, selection, Direction::Up).unwrap());
        assert_eq!(
            after,
            input.replace("fn p() {} fn a() {}", "fn a() {} fn p() {}")
        );
        assert_eq!(
            selected,
            Span::new(selection.start - a.start, selection.end - a.start)
        );
    }
}

#[test]
fn variant_attributes_and_docs_travel_but_separators_stay() {
    let left = "    /// The left case.\n    #[codec::rename(\"left\")]\n    Left(i32)";
    let right = "    #[codec::rename(\"right\")]\n    Right";
    for source in [SOURCE.to_owned(), SOURCE.replace("Right,", "Right")] {
        let edit = movement(&source, marked(&source, "rename(\"right\")"), Direction::Up).unwrap();
        let (result, _) = apply(&source, edit);
        assert_eq!(
            result,
            source.replace(&format!("{left},\n{right}"), &format!("{right},\n{left}"))
        );
    }
}

#[test]
fn inline_items_keep_indentation_and_module_docs_never_move() {
    let input = SOURCE.replace(
        "fn alpha() {}\n\n    fn beta() {}",
        "fn alpha() {} fn beta() {}",
    );
    let edit = movement(&input, marked(&input, "fn beta"), Direction::Up).unwrap();
    let (after, selection) = apply(&input, edit);
    assert!(after.contains("\n    fn beta() {} fn alpha() {}\n"));
    assert_eq!(selection, marked(&after, "fn beta"));

    let input = SOURCE.replace("notes.\n\n///", "notes.\n///");
    let edit = movement(&input, marked(&input, "pub fn"), Direction::Down).unwrap();
    let (after, _, module) = apply_and_parse(&input, edit);
    assert!(after.starts_with("//! Module notes.\nstruct Marker;\n\n/// First"));
    assert_eq!(module.module_documentation(), "Module notes.");
    assert_eq!(module.items().next().unwrap().documentation(), "");
}

#[test]
fn refuses_unrelated_trivia_scope_boundaries_statements_and_recovery() {
    for insertion in [
        "// unrelated\n",
        "//! module\n",
        "/* barrier */\n",
        "use other;\n",
    ] {
        let source = SOURCE.replace("struct Marker;", &format!("{insertion}struct Marker;"));
        assert!(movement(&source, marked(&source, "pub fn"), Direction::Down).is_none());
    }
    for (needle, direction) in [
        ("//!", Direction::Down),
        ("fn one", Direction::Up),
        ("fn two", Direction::Down),
        ("fn beta", Direction::Down),
        ("Right", Direction::Down),
        ("val label", Direction::Down),
        ("(1,)", Direction::Down),
    ] {
        assert!(
            movement(SOURCE, marked(SOURCE, needle), direction).is_none(),
            "{needle}"
        );
    }
    let unclosed = SOURCE.replace("\n}\n\ntrait Pair", "\n\ntrait Pair");
    assert!(movement(&unclosed, marked(&unclosed, "impl Marker"), Direction::Up).is_none());
    for broken in ["struct Marker; // trailing", "struct Marker"] {
        let source = SOURCE.replace("struct Marker;", broken);
        assert!(
            movement(&source, marked(&source, "pub fn"), Direction::Down).is_none(),
            "{broken}"
        );
    }
}

#[test]
fn cancellation_and_invalid_byte_ranges_are_not_edits() {
    let file = SourceFile::new("memory://cancel.kgr", SOURCE);
    let selection = marked(SOURCE, "fn one");
    let cancel = CancellationToken::default();
    cancel.cancel();
    assert!(move_item(&file, selection, Direction::Up, &cancel).is_err());
    assert!(join_lines(&file, selection, &cancel).is_err());
    let split = marked(SOURCE, "🦀").start + 1;
    for invalid in [
        Span::new(split, split),
        Span::new(4, 2),
        Span::new(0, usize::MAX),
    ] {
        assert!(join(SOURCE, invalid).is_none());
        assert!(movement(SOURCE, invalid, Direction::Down).is_none());
    }
}
