use crate::{
    line_index::Position,
    source::{SourceFile, Utf16Edit, Utf16EditError},
};

fn position(line: usize, character: usize) -> Position {
    Position { line, character }
}

fn replace(start: (usize, usize), end: (usize, usize), text: &str) -> Utf16Edit {
    Utf16Edit::Range {
        range: position(start.0, start.1)..position(end.0, end.1),
        text: text.into(),
    }
}

#[test]
fn utf16_edit_batches_use_intermediate_coordinates_and_preserve_line_endings() {
    let text = "中😀x\r\nlast\n";
    let source = SourceFile::new("edits.kgr", text);
    let edited = source
        .apply_utf16_edits([
            replace((0, 1), (0, 3), "文🙂\r\n"),
            replace((1, 100), (2, 0), "-"),
            replace((2, 0), (2, 0), "tail"),
        ])
        .unwrap();
    assert_eq!(edited, "中文🙂\r\nx-last\ntail");
    assert_eq!(source.text(), text);

    let replaced = source
        .apply_utf16_edits([
            replace((0, 0), (0, 1), ""),
            Utf16Edit::Full("😀\n".into()),
            replace((0, 2), (1, 0), "文"),
        ])
        .unwrap();
    assert_eq!(replaced, "😀文");
}

#[test]
fn utf16_edit_batches_reject_invalid_ranges_even_before_a_full_replacement() {
    let text = "中😀\r\n";
    let source = SourceFile::new("edits.kgr", text);
    for (start, end, expected) in [
        (
            (0, 0),
            (2, 0),
            Utf16EditError::InvalidPosition {
                line: 2,
                character: 0,
            },
        ),
        (
            (0, 1),
            (0, 2),
            Utf16EditError::InvalidPosition {
                line: 0,
                character: 2,
            },
        ),
        ((0, 100), (0, 10), Utf16EditError::ReversedRange),
        ((1, 0), (0, 3), Utf16EditError::ReversedRange),
    ] {
        assert_eq!(
            source.apply_utf16_edits([
                replace(start, end, "invalid"),
                Utf16Edit::Full("otherwise valid".into()),
            ]),
            Err(expected)
        );
        assert_eq!(source.text(), text);
    }
}
