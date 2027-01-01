use super::{MAX_ON_TYPE_BYTES, Settings, run_on_type};
use crate::language::{offset, range};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_format::{Newline, Options};
use kagari_source::source::SourceFile;
use lsp_types::{FormattingOptions, Position, Range, TextEdit};
use serde_json::from_value;
use std::sync::{Arc, OnceLock};

// Deliberately missing spaces at the two VS Code typing sites.
const DRAFT: &str = include_str!("../../../tests/fixtures/lsp/on-type-unformatted.kgr");

fn edits(input: &SourceFile, position: Position, ch: &str, options: Options) -> Vec<TextEdit> {
    from_value(run_on_type(input, position, ch, options, &CancellationToken::default()).unwrap())
        .unwrap()
}

fn apply(input: &SourceFile, ch: &str, options: Options) -> (String, usize, TextEdit) {
    let caret = input.text().rfind(ch).unwrap() + ch.len();
    let position = range(input, Span::new(caret, caret)).unwrap().start;
    let [edit] = edits(input, position, ch, options)
        .try_into()
        .unwrap_or_else(|edits: Vec<_>| panic!("expected one edit: {edits:?}"));
    let start = offset(input, edit.range.start).unwrap();
    let end = offset(input, edit.range.end).unwrap();
    assert!(end < caret);
    let mut output = input.text().to_owned();
    output.replace_range(start..end, &edit.new_text);
    let after = caret - (end - start) + edit.new_text.len();
    assert!(output[..after].ends_with(ch));
    (output, after, edit)
}

#[test]
fn on_type_host_samples_minimize_the_edit_before_the_caret() {
    for eol in ["\n", "\r\n"] {
        let text = DRAFT.replace('\n', eol);
        let input = SourceFile::new("draft.kgr", &text);
        for (ch, expected, line, start, end, inserted) in [
            (";", text.replace("x=1", "x = 1"), 1, 9, 10, " = "),
            ("}", text.replace("(){}", "() {}"), 4, 11, 11, " "),
        ] {
            let (output, after, edit) = apply(&input, ch, Options::default());
            assert_eq!(
                edit,
                TextEdit::new(
                    Range::new(Position::new(line, start), Position::new(line, end)),
                    inserted.to_owned()
                )
            );
            assert_eq!(output, expected);
            assert_eq!(after, expected.rfind(ch).unwrap() + 1);
            let formatted = SourceFile::new("draft.kgr", output);
            let position = range(&formatted, Span::new(after, after)).unwrap().start;
            assert!(edits(&formatted, position, ch, Options::default()).is_empty());
        }
    }
}

#[test]
fn on_type_reuses_project_layout_width_and_client_indentation() {
    let settings = Settings {
        projects: vec![Arc::new(OnceLock::from(Ok(Options {
            newline: Newline::Crlf,
            ..Options::default()
        })))],
        max_width: Ok(Some(24)),
    };
    let options = settings
        .options(FormattingOptions {
            tab_size: 2,
            insert_spaces: false,
            ..FormattingOptions::default()
        })
        .unwrap();
    let input = SourceFile::new(
        "layout.kgr",
        DRAFT.replace("x=1", "x=call(first_value,second_value)"),
    );
    let (output, _, _) = apply(&input, ";", options);
    assert!(
        output.contains(
            "val x =\r\n    \tcall(\r\n    \t\tfirst_value,\r\n    \t\tsecond_value,\r\n    \t);"
        ),
        "{output:?}"
    );
}

#[test]
fn on_type_checks_utf16_trigger_coordinates_budget_and_cancellation() {
    let text = DRAFT.replace("val x", "/* 🦀 */ val x");
    let input = SourceFile::new("positions.kgr", &text);
    let options = Options::default();
    let (output, _, edit) = apply(&input, ";", options);
    assert_eq!(edit.range.start, Position::new(1, 18));
    assert_eq!(output, text.replace("x=1", "x = 1"));
    for (position, ch) in [
        (Position::new(1, 8), ";"), // middle of a surrogate pair
        (Position::new(1, 200), ";"),
        (Position::new(1, 20), ";"),
        (Position::new(1, 21), "}"),
        (Position::new(1, 21), "\n"),
        (Position::new(1, 21), "1;"),
        (Position::new(0, 0), ""),
    ] {
        assert!(edits(&input, position, ch, options).is_empty());
    }
    let oversized = SourceFile::new(
        "large.kgr",
        format!("{DRAFT}{}", " ".repeat(MAX_ON_TYPE_BYTES)),
    );
    let caret = Position::new(1, 12);
    assert!(edits(&oversized, caret, ";", options).is_empty());
    let cancel = CancellationToken::default();
    cancel.cancel();
    assert!(run_on_type(&oversized, caret, ";", options, &cancel).is_err());
}
