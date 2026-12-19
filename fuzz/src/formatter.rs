//! Formatter checks across full-file and revision-bound range edits.

use std::collections::HashSet;

use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_format::{FormatError, IndentStyle, Newline, Options, RangeEdit, format, format_range};
use kagari_source::{presentation::DiagnosticRecord, source::SourceFile};
use kagari_syntax::{
    ast::visit::{ElementRef, NodeRef},
    kind::{
        SyntaxKind,
        SyntaxKind::{
            ArrayExpr, CallExpr, ClosureParamList, Comma, DotDot, FieldInitList, FieldList,
            FunctionType, GenericParamList, Gt, LBrace, LBracket, LParen, Lt, MatchArmList,
            ParamList, Pattern, Pipe, RBrace, RBracket, RParen, Semi, StructUpdateBase, TupleExpr,
            TupleType, TypeList, UseTreeList, VariantList,
        },
    },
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
                indent_style: IndentStyle::Spaces,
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
            return if check_recovered_prefix(&source, &parsed, options, &records, &cancel) {
                Outcome::RangeEdit
            } else {
                Outcome::Diagnostics
            };
        }
        Err(error) => panic!("formatter whole file: {error:?}"),
    };
    assert!(
        parsed.diagnostics().is_empty(),
        "formatter accepted malformed source"
    );
    let original = Witness::new(&parsed, text);
    equivalent(&original, &output, &cancel);
    let output_file = SourceFile::new(source.name(), &output);
    assert_eq!(
        format(&output_file, options, &cancel).expect("format second pass"),
        output,
        "formatter whole file idempotence"
    );

    if check_range(&source, &original, options, token, &cancel) {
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

struct Witness<'a> {
    text: &'a str,
    nodes: Vec<(SyntaxKind, usize)>,
    operators: Vec<(usize, SyntaxKind, &'a str)>,
    tokens: Vec<(TokenKind, Span)>,
    optional_commas: HashSet<usize>,
}

impl<'a> Witness<'a> {
    fn new(parse: &Parse, text: &'a str) -> Self {
        let module = parse.module();
        let mut pending = vec![NodeRef::ModuleBody(module.body())];
        let mut nodes = Vec::new();
        let mut operators = Vec::new();
        let mut optional_commas = HashSet::new();
        while let Some(node) = pending.pop() {
            let elements = node.elements();
            if let Some(comma) = optional_final_comma(node.kind(), &elements) {
                optional_commas.insert(comma.start);
            }
            for element in &elements {
                if let ElementRef::Operator(operator) = element {
                    let start = operator.first_token().span().start;
                    let end = operator.last_token().span().end;
                    operators.push((nodes.len(), operator.kind(), &text[start..end]));
                }
            }
            let before = pending.len();
            pending.extend(
                elements
                    .into_iter()
                    .rev()
                    .filter_map(|element| match element {
                        ElementRef::Node(child) => Some(child),
                        _ => None,
                    }),
            );
            nodes.push((node.kind(), pending.len() - before));
        }
        Self {
            text,
            nodes,
            operators,
            tokens: significant(text),
            optional_commas,
        }
    }

    fn retained(&self) -> impl Iterator<Item = &(TokenKind, Span)> {
        self.tokens.iter().filter(|(kind, span)| {
            *kind != TokenKind::Comma || !self.optional_commas.contains(&span.start)
        })
    }

    fn spelling(&self) -> impl Iterator<Item = (&TokenKind, &str)> {
        self.retained()
            .map(|(kind, span)| (kind, &self.text[span.start..span.end]))
    }

    fn remap(&self, selection: Span, replacement: &Self) -> Span {
        // A final comma can disappear. Its preceding code token still belongs to
        // the selected list element. A selected comment remains its own anchor.
        let (anchor, _) = self
            .retained()
            .enumerate()
            .take_while(|(_, (_, span))| span.start <= selection.start)
            .filter(|(_, (kind, span))| *span == selection || !kind.is_trivia())
            .last()
            .expect("selected token has a surviving anchor");
        replacement
            .retained()
            .nth(anchor)
            .expect("surviving token in edited source")
            .1
    }
}

fn has_kind(element: &ElementRef<'_>, kind: SyntaxKind) -> bool {
    matches!(element, ElementRef::Token(token) if token.kind() == kind)
}

// Use the concrete punctuation owned by each parsed node as the oracle. The
// formatter's list classifier and planned edits are intentionally unavailable here.
fn optional_final_comma(kind: SyntaxKind, elements: &[ElementRef<'_>]) -> Option<Span> {
    let (open, close) = match kind {
        CallExpr | ParamList | FunctionType | TypeList | TupleExpr | TupleType => (LParen, RParen),
        FieldInitList | FieldList | MatchArmList | UseTreeList | VariantList => (LBrace, RBrace),
        ArrayExpr => (LBracket, RBracket),
        GenericParamList => (Lt, Gt),
        ClosureParamList => (Pipe, Pipe),
        Pattern if elements.iter().any(|element| has_kind(element, LBrace)) => (LBrace, RBrace),
        Pattern => (LParen, RParen),
        _ => return None,
    };
    let start = elements
        .iter()
        .position(|element| has_kind(element, open))?;
    let remainder = &elements[start + 1..];
    let end = remainder
        .iter()
        .position(|element| has_kind(element, close))?;
    let body = &remainder[..end];
    let mut tail = body.iter().rev().filter(
        |element| !matches!(element, ElementRef::Token(token) if token.lexical_kind().is_trivia()),
    );
    let ElementRef::Token(comma) = tail.next()? else {
        return None;
    };
    if comma.kind() != Comma {
        return None;
    }
    match tail.next()? {
        ElementRef::Node(entry) if entry.kind() != StructUpdateBase => {}
        ElementRef::Token(token) if kind == Pattern && token.kind() == DotDot => {}
        _ => return None,
    }

    let plain_tuple = matches!(kind, TupleExpr | TupleType)
        || (kind == Pattern
            && open == LParen
            && !elements[..start]
                .iter()
                .any(|part| matches!(part, ElementRef::Node(_))));
    let has_rest = kind == Pattern && body.iter().any(|element| has_kind(element, DotDot));
    if plain_tuple
        && !has_rest
        && body
            .iter()
            .filter(|part| matches!(part, ElementRef::Node(_)))
            .nth(1)
            .is_none()
    {
        return None;
    }
    if kind == ArrayExpr && body.iter().any(|element| has_kind(element, Semi)) {
        return None;
    }
    Some(comma.span())
}

fn equivalent<'a>(
    original: &Witness<'_>,
    replacement: &'a str,
    cancel: &CancellationToken,
) -> Witness<'a> {
    let file = SourceFile::new("replacement.kgr", replacement);
    let parsed = parse(&file, Default::default(), cancel).expect("fresh token");
    assert!(
        parsed.diagnostics().is_empty(),
        "formatter produced malformed source"
    );
    let edited = Witness::new(&parsed, replacement);
    assert_eq!(
        original.nodes, edited.nodes,
        "formatter ordered grammar tree"
    );
    assert_eq!(
        original.operators, edited.operators,
        "formatter parsed operator roles"
    );
    assert!(
        original.spelling().eq(edited.spelling()),
        "formatter token spelling"
    );
    edited
}

fn check_range(
    source: &SourceFile,
    original: &Witness<'_>,
    options: Options,
    token: Option<usize>,
    cancel: &CancellationToken,
) -> bool {
    let text = source.text();
    let selected = token
        .filter(|_| !original.tokens.is_empty())
        .map(|i| original.tokens[i % original.tokens.len()].1);
    let selection = selected.unwrap_or_else(|| Span::new(0, text.len()));
    let Some(edit) =
        format_range(source, selection, options, cancel).expect("formatter selected range")
    else {
        return false;
    };
    let updated = apply_edit(text, &edit);
    let edited = equivalent(original, &updated, cancel);
    let remapped = selected.map_or_else(
        || Span::new(0, updated.len()),
        |selection| original.remap(selection, &edited),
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

fn apply_edit(text: &str, edit: &RangeEdit) -> String {
    let Span { start, end } = edit.range;
    assert!(text.get(start..end).is_some(), "formatter range boundaries");
    let mut updated = text.to_owned();
    updated.replace_range(start..end, &edit.replacement);
    assert_eq!(&updated[..start], &text[..start]);
    assert_eq!(&updated[start + edit.replacement.len()..], &text[end..]);
    updated
}

fn first_siblings(parsed: &Parse) -> Option<[(SyntaxKind, Span); 2]> {
    let module = parsed.module();
    let mut children = NodeRef::ModuleBody(module.body()).children();
    Some([children.next()?, children.next()?].map(|child| (child.kind(), child.body_span())))
}

fn check_recovered_prefix(
    source: &SourceFile,
    original: &Parse,
    options: Options,
    records: &[DiagnosticRecord],
    cancel: &CancellationToken,
) -> bool {
    let Some([(first_kind, first), (sibling_kind, sibling)]) = first_siblings(original) else {
        return false;
    };
    if first.start == first.end || first.end > sibling.start {
        return false;
    }
    let edit = match format_range(source, first, options, cancel) {
        Ok(Some(edit)) => edit,
        Ok(None) | Err(FormatError::Preservation) => return false,
        Err(FormatError::Diagnostics(refused)) => {
            assert_eq!(refused, records, "refusal reports the original revision");
            return false;
        }
        Err(error) => panic!("formatter recovered range: {error:?}"),
    };
    assert!(edit.range.start < first.end && edit.range.end <= sibling.start);
    let suffix_offset = |offset: usize| {
        edit.range.start
            + edit.replacement.len()
            + offset
                .checked_sub(edit.range.end)
                .expect("original suffix byte")
    };
    let shift_span = |span: Span| Span::new(suffix_offset(span.start), suffix_offset(span.end));
    let text = source.text();
    let updated = SourceFile::new(source.name(), apply_edit(text, &edit));
    let edited = parse(&updated, Default::default(), cancel).expect("fresh token");
    let [
        (edited_kind, edited_item),
        (edited_sibling_kind, edited_sibling),
    ] = first_siblings(&edited).expect("formatted text keeps the first two root items");
    assert_eq!(edited_kind, first_kind);
    assert_eq!(edited_sibling_kind, sibling_kind);
    assert_eq!(
        edited_sibling,
        shift_span(sibling),
        "recovered sibling seam"
    );

    assert_eq!(original.diagnostics().len(), edited.diagnostics().len());
    for (before, after) in original
        .diagnostics()
        .iter()
        .zip(edited.diagnostics().iter())
    {
        let span = before
            .span
            .expect("recovery edit requires located diagnostics");
        assert!(
            span.start > sibling.start,
            "recovery starts inside the later item"
        );
        assert_eq!(before.kind, after.kind);
        assert_eq!(before.severity, after.severity);
        assert_eq!(after.span, Some(shift_span(span)));
        assert_eq!(after.related(), before.related().map(shift_span));
    }

    // The clean prefix is parsed independently of the malformed remainder.
    let prefix = &text[..sibling.start];
    let prefix_file = SourceFile::new(source.name(), prefix);
    let prefix_parse = parse(&prefix_file, Default::default(), cancel).expect("fresh token");
    assert!(
        prefix_parse.diagnostics().is_empty(),
        "range edit requires a clean prefix"
    );
    equivalent(
        &Witness::new(&prefix_parse, prefix),
        &updated.text()[..edited_sibling.start],
        cancel,
    );
    assert!(
        format_range(&updated, edited_item, options, cancel)
            .expect("formatter repeated recovered range")
            .is_none(),
        "formatter recovered range idempotence"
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
            } else if name == "recover-clean-prefix.kgr" {
                assert_eq!(
                    outcome,
                    Outcome::RangeEdit,
                    "clean item before damaged sibling"
                );
                let crlf = str::from_utf8(&bytes).unwrap().replace('\n', "\r\n");
                assert_eq!(check_input(crlf.as_bytes()), Outcome::RangeEdit);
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

    #[test]
    fn formatter_remaps_a_disappearing_comma_to_its_argument() {
        let bytes = seed_inputs("formatter")
            .find(|(name, _)| name == "comma-roles.kgr")
            .unwrap()
            .1;
        let input = str::from_utf8(&bytes).unwrap();
        let source = SourceFile::new("formatter.kgr", input);
        let cancel = CancellationToken::default();
        let parsed = parse(&source, Default::default(), &cancel).unwrap();
        assert!(parsed.diagnostics().is_empty());
        let original = Witness::new(&parsed, input);
        assert_eq!(
            original.optional_commas.len(),
            2,
            "tuple and call tail only"
        );
        assert!(
            original
                .operators
                .iter()
                .any(|(_, kind, text)| *kind == SyntaxKind::Shr && *text == ">>")
        );
        let comma = input.find("consume(singleton,").unwrap() + "consume(singleton".len();
        let index = original
            .tokens
            .iter()
            .position(|(_, span)| span.start == comma)
            .unwrap();
        let selection = original.tokens[index].1;
        assert!(original.optional_commas.contains(&selection.start));

        let options = Options::default();
        let edit = format_range(&source, selection, options, &cancel)
            .unwrap()
            .unwrap();
        let mut output = input.to_owned();
        output.replace_range(edit.range.start..edit.range.end, &edit.replacement);
        assert!(output.contains("consume(singleton);"));
        assert!(output.contains("val singleton=(1,);"));
        let edited = equivalent(&original, &output, &cancel);
        let remapped = original.remap(selection, &edited);
        assert_eq!(&output[remapped.start..remapped.end], "singleton");

        let mut recipe = vec![0, 80, 3, 0, u8::try_from(index).unwrap()];
        recipe.extend_from_slice(&bytes);
        assert_eq!(check_input(&recipe), Outcome::RangeEdit);
    }
}
