use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    span::Span,
};
use kagari_source::{line_index::PositionEncoding, source::SourceFile};

use super::{FoldKind, folding_ranges, selection_ranges};

#[test]
fn folds_authored_bodies_and_comments_but_not_single_line_arms() {
    let text = include_str!("../../../tests/fixtures/lsp/syntax-structure.kgr");
    let input = SourceFile::new("memory://folding.kgr", text);
    let folds = folding_ranges(&input, &CancellationToken::default()).unwrap();
    let lines_and_kinds = folds
        .iter()
        .map(|fold| {
            let line = |offset| input.position(offset, PositionEncoding::Utf8).unwrap().line;
            (
                line(fold.span.start) + 1,
                line(fold.span.end) + 1,
                fold.kind,
            )
        })
        .collect::<Vec<_>>();
    use FoldKind::{Comment, Imports, Region};
    assert_eq!(
        lines_and_kinds,
        [
            (2, 44, Region), // inline module
            (3, 6, Imports),
            (8, 9, Comment),
            (11, 13, Region), // struct
            (14, 19, Region), // enum
            (16, 18, Region), // named variant payload
            (20, 25, Region), // trait
            (26, 33, Region), // impl
            (30, 32, Region), // method
            (34, 35, Comment),
            (36, 43, Region), // function
            (37, 42, Region), // match arm list
            (39, 41, Region), // multiline arm
            (39, 41, Region), // block expression inside the arm
        ]
    );
    let contents = |index: usize| {
        let span = folds[index].span;
        &text[span.start..span.end]
    };
    assert_eq!(
        contents(1),
        "\n        Left, // Nested imports retain their own fold.\n        Right,\n    "
    );
    assert_eq!(
        contents(9),
        "/* A comment with delimiters that are not syntax: {\n       } */"
    );
    assert_eq!(
        contents(12),
        "_ => {\n                value + 1\n            }"
    );
    assert_eq!(contents(13), "\n                value + 1\n            ");
}

#[test]
fn adjacent_imports_follow_authored_groups_without_crossing_recovery() {
    // Keep the missing path segment and terminator in the last group.
    let text = include_str!("../../../tests/fixtures/lsp/syntax-import-runs.kgr");
    let input = SourceFile::new("imports.kgr", text);
    let folds = folding_ranges(&input, &CancellationToken::default()).unwrap();
    let groups = folds
        .iter()
        .filter(|fold| fold.kind == FoldKind::Imports)
        .map(|fold| &text[fold.span.start..fold.span.end])
        .collect::<Vec<_>>();
    assert_eq!(
        groups,
        [
            "use crate::a;\nuse crate::b;\nuse crate::c;",
            "pub use crate::e;\npub use crate::f;",
            "pub(crate) use crate::h;\npub(crate) use crate::i;",
            "use super::a;\n    use super::pair::{\n        Left,\n        Right,\n    };\n    use super::c;",
            "\n        Left,\n        Right,\n    ",
            "use four;\nuse five;",
        ]
    );
}

#[test]
fn unclosed_body_does_not_fold_using_a_nested_closing_brace() {
    let input = SourceFile::new(
        "partial.kgr",
        "impl Shape {\n    fn area(self) -> i32 {\n        3\n    }\n",
    );
    let folds = folding_ranges(&input, &CancellationToken::default()).unwrap();
    assert_eq!(folds.len(), 1);
    assert_eq!(folds[0].kind, FoldKind::Region);
    let span = folds[0].span;
    assert_eq!(&input.text()[span.start..span.end], "\n        3\n    ");
}

#[test]
fn selection_expands_real_tokens_through_strictly_enclosing_nodes() {
    let text = include_str!("../../../tests/fixtures/lsp/syntax-structure.kgr");
    let input = SourceFile::new("memory://selection.kgr", text);
    let value = text.find("value + 1").unwrap();
    let doc = text.find("/// A generic box.").unwrap();
    let chains = selection_ranges(
        &input,
        &[value, doc, value, text.len()],
        &CancellationToken::default(),
    )
    .unwrap();
    let strings = |index: usize| {
        chains[index]
            .iter()
            .map(|span| &text[span.start..span.end])
            .collect::<Vec<_>>()
    };
    let expression = strings(0);
    assert_eq!(
        &expression[..4],
        [
            "value",
            "value + 1",
            "{\n                value + 1\n            }",
            "_ => {\n                value + 1\n            }",
        ]
    );
    assert!(expression[4].starts_with("{\n            0 => 1,"));
    assert!(expression[5].starts_with("match value {"));
    assert!(expression[6].starts_with("{\n        match value {"));
    assert!(expression[7].starts_with("fn pick(value:"));
    assert!(expression[8].starts_with("{\n    use"));
    assert!(expression[9].starts_with("mod shapes {"));
    assert_eq!(expression[10..], [text]);
    assert_eq!(strings(1)[0], "/// A generic box.");
    assert_eq!(chains[0], chains[2]);
    assert_eq!(chains[3], [Span::new(0, text.len())]);
    for chain in chains {
        assert!(chain.windows(2).all(|pair| {
            let [inner, outer] = [pair[0], pair[1]];
            inner != outer && outer.start <= inner.start && inner.end <= outer.end
        }));
    }
}

#[test]
fn selection_keeps_trivia_and_recovered_tokens_at_their_byte_boundaries() {
    let text = "// 😀\r\nfn partial() { (x +";
    let input = SourceFile::new("partial.kgr", text);
    let cancel = CancellationToken::default();
    let newline = text.find('\r').unwrap();
    let operator = text.find('+').unwrap();
    let ranges = selection_ranges(&input, &[newline, operator, 4], &cancel).unwrap();
    assert_eq!(
        ranges[0],
        [Span::new(newline, newline + 2), Span::new(0, text.len())]
    );
    assert_eq!(ranges[1][0], Span::new(operator, operator + 1));
    assert_eq!(ranges[1].last(), Some(&Span::new(0, text.len())));
    assert!(
        ranges[2].is_empty(),
        "a byte inside an emoji is not a cursor position"
    );
    cancel.cancel();
    assert_eq!(
        selection_ranges(&input, &[operator], &cancel),
        Err(Cancelled)
    );
    assert_eq!(folding_ranges(&input, &cancel), Err(Cancelled));
}
