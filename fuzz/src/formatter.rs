//! Formatter checks across full-file and revision-bound range edits.

use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_format::{FormatError, Newline, Options, format, format_range};
use kagari_source::source::SourceFile;
use kagari_syntax::{
    ast::visit::NodeRef,
    lexer::lex,
    parser::{Parse, parse},
    token::TokenKind,
};

pub const MAX_INPUT_BYTES: usize = 8 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Oversized,
    InvalidUtf8,
    Diagnostics,
    Formatted,
    RangeEdit,
}

/// Raw UTF-8 uses defaults. A leading zero and four option bytes select width,
/// indentation, line endings and a token selection, followed by UTF-8 source.
pub fn check_input(data: &[u8]) -> Outcome {
    let (text, options, token) = match decode(data) {
        Ok(input) => input,
        Err(reason) => return reason,
    };
    check_text(text, options, token)
}

/// Returns the source text with the optional recipe header removed.
pub fn materialize(data: &[u8]) -> Option<&str> {
    decode(data).ok().map(|(source, _, _)| source)
}

fn decode(data: &[u8]) -> Result<(&str, Options, Option<usize>), Outcome> {
    if data.len() > MAX_INPUT_BYTES {
        return Err(Outcome::Oversized);
    }
    let (options, token, data) = match data {
        [0, width, indent, newline, token, rest @ ..] => (
            Options {
                max_width: 20 + usize::from(*width),
                indent_width: 1 + usize::from(*indent % 16),
                newline: [Newline::Preserve, Newline::Lf, Newline::Crlf][usize::from(*newline % 3)],
            },
            Some(usize::from(*token)),
            rest,
        ),
        _ => (Options::default(), None, data),
    };
    let text = str::from_utf8(data).map_err(|_| Outcome::InvalidUtf8)?;
    Ok((text, options, token))
}

fn check_text(text: &str, options: Options, token: Option<usize>) -> Outcome {
    let source = SourceFile::new("formatter.kgr", text);
    let cancel = CancellationToken::default();
    let parsed = parse(&source, Default::default(), &cancel).expect("fresh token");
    let output = match format(&source, options, &cancel) {
        Ok(output) => output,
        Err(FormatError::Diagnostics(records)) => {
            assert_eq!(records.len(), parsed.diagnostics().len());
            assert!(!records.is_empty(), "formatter syntax diagnostics");
            for location in records.iter().filter_map(|record| record.span) {
                assert_eq!(source.span(location.range), Some(location));
            }
            assert!(matches!(
                format_range(&source, Span::new(0, text.len()), options, &cancel),
                Err(FormatError::Diagnostics(range_records)) if range_records == records
            ));
            return Outcome::Diagnostics;
        }
        Err(error) => panic!("formatter whole file: {error:?}"),
    };
    assert!(
        parsed.diagnostics().is_empty(),
        "formatter accepted malformed source"
    );
    equivalent(&parsed, text, &output, &cancel);
    let output_file = SourceFile::new(source.name(), &output);
    assert_eq!(
        format(&output_file, options, &cancel).expect("format second pass"),
        output,
        "formatter whole file idempotence"
    );

    if check_range(&source, &parsed, options, token, &cancel) {
        Outcome::RangeEdit
    } else {
        Outcome::Formatted
    }
}

fn significant(text: &str) -> Vec<(TokenKind, Span)> {
    lex(text)
        .iter()
        .filter(|token| !matches!(token.kind, TokenKind::Whitespace | TokenKind::Eof))
        .map(|token| (token.kind.clone(), token.span))
        .collect()
}

fn equivalent(original: &Parse, text: &str, replacement: &str, cancel: &CancellationToken) {
    let file = SourceFile::new("replacement.kgr", replacement);
    let parsed = parse(&file, Default::default(), cancel).expect("fresh token");
    assert!(
        parsed.diagnostics().is_empty(),
        "formatter produced malformed source"
    );
    let original_module = original.module();
    let parsed_module = parsed.module();
    let nodes = |node: NodeRef<'_>| {
        node.descendants()
            .map(|node| (node.kind(), node.children().count()))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        nodes(NodeRef::ModuleBody(original_module.body())),
        nodes(NodeRef::ModuleBody(parsed_module.body())),
        "formatter ordered grammar tree"
    );
    let spelling = |source: &str| {
        significant(source)
            .into_iter()
            .map(|(kind, range)| (kind, source[range.start..range.end].to_owned()))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        spelling(text),
        spelling(replacement),
        "formatter token spelling"
    );
}

fn check_range(
    source: &SourceFile,
    parsed: &Parse,
    options: Options,
    token: Option<usize>,
    cancel: &CancellationToken,
) -> bool {
    let text = source.text();
    let tokens = significant(text);
    let selected = token
        .filter(|_| !tokens.is_empty())
        .map(|i| i % tokens.len());
    let selection = selected.map_or_else(|| Span::new(0, text.len()), |index| tokens[index].1);
    let Some(edit) =
        format_range(source, selection, options, cancel).expect("formatter selected range")
    else {
        return false;
    };
    let Span { start, end } = edit.range;
    assert!(text.get(start..end).is_some(), "formatter range boundaries");
    let mut updated = text.to_owned();
    updated.replace_range(start..end, &edit.replacement);
    assert_eq!(&updated[..start], &text[..start]);
    assert_eq!(&updated[start + edit.replacement.len()..], &text[end..]);
    equivalent(parsed, text, &updated, cancel);

    // The significant-token inventory is unchanged. Map the selection by
    // token position in that inventory, after applying the edit.
    let remapped = selected.map_or_else(
        || Span::new(0, updated.len()),
        |index| significant(&updated)[index].1,
    );
    let updated = SourceFile::new(source.name(), updated);
    assert!(
        format_range(&updated, remapped, options, cancel)
            .expect("formatter repeated range")
            .is_none(),
        "formatter range idempotence"
    );
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::seed_inputs;

    #[test]
    fn formatter_controls_reach_diagnostics_and_apply_range_edits() {
        assert_eq!(check_input(b"fn broken("), Outcome::Diagnostics);
        assert_eq!(check_input(b""), Outcome::Formatted);
        assert_eq!(check_input(b"\xff"), Outcome::InvalidUtf8);
        assert_eq!(
            check_input(&vec![b' '; MAX_INPUT_BYTES + 1]),
            Outcome::Oversized
        );

        let mut range_edits = 0;
        for (name, bytes) in seed_inputs("formatter") {
            let outcome = check_input(&bytes);
            assert!(
                !matches!(outcome, Outcome::Oversized | Outcome::InvalidUtf8),
                "{name}: {outcome:?}"
            );
            range_edits += usize::from(outcome == Outcome::RangeEdit);
            if name == "commented-range.kgr" {
                let text = str::from_utf8(&bytes).unwrap().replace('\n', "\r\n");
                let mut recipe = vec![0, 5, 1, 2, 7];
                recipe.extend_from_slice(text.as_bytes());
                assert_eq!(check_input(&recipe), Outcome::RangeEdit);
            }
        }
        assert!(range_edits > 0, "formatter controls need a real edit");
    }

    #[test]
    fn formatter_distinguishes_cancelled_from_invalid_byte_range() {
        let source = SourceFile::new("range.kgr", "fn f() { '🙂' }");
        let options = Options::default();
        let cancel = CancellationToken::default();
        let inside = source.text().find('🙂').unwrap() + 1;
        assert!(matches!(
            format_range(&source, Span::new(inside, inside), options, &cancel),
            Err(FormatError::InvalidRange)
        ));
        cancel.cancel();
        assert!(matches!(
            format_range(&source, Span::new(0, 2), options, &cancel),
            Err(FormatError::Cancelled)
        ));
    }
}
