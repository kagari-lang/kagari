use crate::{
    line_index::{Position, PositionEncoding},
    source::{SourceFile, Utf16Edit, Utf16EditError},
};
use proptest::{
    collection::vec,
    prelude::{ProptestConfig, any},
    prop_assert_eq, proptest,
    sample::select,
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

fn coordinates(text: &str) -> Vec<(usize, Position)> {
    let mut offsets = Vec::new();
    let mut start = 0;
    for (line, raw) in text.split('\n').enumerate() {
        let next = start + raw.len();
        let body = if next < text.len() {
            raw.strip_suffix('\r').unwrap_or(raw)
        } else {
            raw
        };
        for (index, _) in body.char_indices().chain([(body.len(), '\0')]) {
            offsets.push((
                start + index,
                position(line, body[..index].encode_utf16().count()),
            ));
        }
        start = next + 1;
    }
    offsets
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn property_utf16_edits_match_direct_text_replacement(
        edits in vec((any::<u8>(), any::<u8>(), select(vec!["", "xy", "世界", "🙂\n", "z\r\n"])), 1..10),
    ) {
        let original = "x🙂\r\né\n";
        let source = SourceFile::new("property-edits.kgr", original);
        let revision = source.revision();
        let mut direct = original.to_owned();
        let mut batch = Vec::new();
        for (left, right, replacement) in edits {
            let view = SourceFile::new("property-staged.kgr", &direct);
            let coordinates = coordinates(&direct);
            for (byte, position) in &coordinates {
                prop_assert_eq!(view.position(*byte, PositionEncoding::Utf16), Some(*position));
                prop_assert_eq!(view.offset(*position, PositionEncoding::Utf16), Some(*byte));
            }
            for (byte, _) in direct.match_indices("\r\n") {
                prop_assert_eq!(view.position(byte + 1, PositionEncoding::Utf16), None);
            }
            for (byte, start) in &coordinates {
                if direct[*byte..].chars().next().is_some_and(|ch| ch.len_utf16() == 2) {
                    let interior = position(start.line, start.character + 1);
                    prop_assert_eq!(
                        view.apply_utf16_edits([Utf16Edit::Range { range: interior..interior, text: String::new() }]),
                        Err(Utf16EditError::InvalidPosition { line: interior.line, character: interior.character })
                    );
                }
            }
            let left = usize::from(left) % coordinates.len();
            let right = usize::from(right) % coordinates.len();
            let (start, start_position) = coordinates[left.min(right)];
            let (end, end_position) = coordinates[left.max(right)];
            batch.push(Utf16Edit::Range { range: start_position..end_position, text: replacement.into() });
            direct.replace_range(start..end, replacement);
        }
        prop_assert_eq!(source.apply_utf16_edits(batch).unwrap(), direct);
        prop_assert_eq!(source.text(), original);
        prop_assert_eq!(source.revision(), revision);
    }
}
