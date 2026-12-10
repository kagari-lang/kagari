//! Pure lossless typed-AST formatting with separate syntax, comment and layout owners.
//! No filesystem operations or semantic analysis occur in this crate.

mod comments;
mod layout;
mod range;
mod syntax;
#[cfg(test)]
mod tests;

use crate::comments::Comments;
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    span::Span,
};
use kagari_source::{presentation::DiagnosticRecord, source::SourceFile};
use kagari_syntax::{
    ast::visit::{ElementRef, NodeRef},
    kind::SyntaxKind,
    lexer::lex_with_cancellation,
    parser::{Parse, ParseOptions, parse},
    token::TokenKind,
};

/// Layout choices; width is a target and never splits literal or comment text.
#[derive(Debug, Clone, Copy)]
pub struct Options {
    pub indent_width: usize,
    pub max_width: usize,
    pub newline: Newline,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            indent_width: 4,
            max_width: 100,
            newline: Newline::Preserve,
        }
    }
}

/// Line endings inserted for layout; literal and comment spelling is preserved.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Newline {
    #[default]
    Preserve,
    Lf,
    Crlf,
}

/// Failure leaves the caller's input untouched; no partial formatted text is returned.
#[derive(Debug)]
pub enum FormatError {
    Diagnostics(Vec<DiagnosticRecord>),
    Cancelled,
    InvalidOptions,
    InvalidRange,
    Preservation,
}

impl From<Cancelled> for FormatError {
    fn from(_: Cancelled) -> Self {
        Self::Cancelled
    }
}

/// Formats one captured source, verifying reparse, token and typed grammar preservation.
/// Syntax errors retain original revision-bound diagnostics. Semantic errors are
/// irrelevant to formatting. Cancellation and failed preservation return no text.
pub fn format(
    source: &SourceFile,
    options: Options,
    cancel: &CancellationToken,
) -> Result<String, FormatError> {
    let parsed = parse_input(source, options, cancel)?;
    let module = parsed.module();
    let root = NodeRef::ModuleBody(module.body());
    let attached = Comments::collect(root, source.text(), cancel)?;
    let doc = syntax::document(root, &attached, cancel)?;
    let output = layout::print(&doc, options, newline(source, options), None, cancel)?;
    verify_preservation(root, source, &output, cancel)?;
    Ok(output)
}

/// Replacement for a byte span in the exact original text passed to [`format_range`].
#[derive(Debug, PartialEq, Eq)]
pub struct RangeEdit {
    pub range: Span,
    pub replacement: String,
}

/// Formats the smallest enclosing complete item or contiguous statements in a selection.
/// The range uses half-open UTF-8 byte offsets. Leading line indentation and bytes
/// outside the returned edit are preserved. A selection without an applicable unit
/// or a fragment already formatted yields no edit.
///
/// Invalid byte boundaries and invalid formatting options return errors. A malformed
/// parse returns diagnostics on `source`; a replacement that changes tokens or the
/// typed grammar is refused. No partial edit is returned on cancellation.
pub fn format_range(
    source: &SourceFile,
    byte_range: Span,
    options: Options,
    cancel: &CancellationToken,
) -> Result<Option<RangeEdit>, FormatError> {
    let text = source.text();
    if text.get(byte_range.start..byte_range.end).is_none() {
        return Err(FormatError::InvalidRange);
    }
    let parsed = parse_input(source, options, cancel)?;
    let module = parsed.module();
    let root = NodeRef::ModuleBody(module.body());
    let comments = Comments::collect(root, text, cancel)?;
    let Some(fragment) = range::find(root, byte_range, &comments, cancel)? else {
        return Ok(None);
    };
    let doc = syntax::fragment(fragment.owner, &fragment.elements, &comments, cancel)?;
    let range = fragment.span;
    let prefix = text[..range.start]
        .rsplit(['\r', '\n'])
        .next()
        .unwrap_or("");
    let replacement = layout::print(
        &doc,
        options,
        newline(source, options),
        Some(prefix),
        cancel,
    )?;
    if replacement == text[range.start..range.end] {
        return Ok(None);
    }
    let mut output =
        String::with_capacity(text.len() - (range.end - range.start) + replacement.len());
    output.push_str(&text[..range.start]);
    output.push_str(&replacement);
    output.push_str(&text[range.end..]);
    verify_preservation(root, source, &output, cancel)?;
    Ok(Some(RangeEdit { range, replacement }))
}

fn parse_input(
    source: &SourceFile,
    options: Options,
    cancel: &CancellationToken,
) -> Result<Parse, FormatError> {
    if !(1..=16).contains(&options.indent_width) || !(20..=1000).contains(&options.max_width) {
        return Err(FormatError::InvalidOptions);
    }
    let parsed = parse(source, ParseOptions::default(), cancel)?;
    if !parsed.diagnostics().is_empty() {
        return Err(FormatError::Diagnostics(
            parsed
                .diagnostics()
                .iter()
                .cloned()
                .map(|diagnostic| DiagnosticRecord::from_diagnostic(diagnostic, source))
                .collect(),
        ));
    }
    Ok(parsed)
}

fn newline(source: &SourceFile, options: Options) -> &'static str {
    match options.newline {
        Newline::Lf => "\n",
        Newline::Crlf => "\r\n",
        Newline::Preserve => {
            let text = source.text();
            if text.contains('\n')
                && text.bytes().enumerate().all(|(index, ch)| {
                    ch != b'\n' || index > 0 && text.as_bytes()[index - 1] == b'\r'
                })
            {
                "\r\n"
            } else {
                "\n"
            }
        }
    }
}

fn verify_preservation(
    root: NodeRef<'_>,
    source: &SourceFile,
    output: &str,
    cancel: &CancellationToken,
) -> Result<(), FormatError> {
    let reparsed = parse(
        &SourceFile::new(source.name(), output),
        ParseOptions::default(),
        cancel,
    )?;
    if !reparsed.diagnostics().is_empty()
        || shape(root, cancel)? != shape(NodeRef::ModuleBody(reparsed.module().body()), cancel)?
        || tokens(source.text(), cancel)? != tokens(output, cancel)?
    {
        return Err(FormatError::Preservation);
    }
    Ok(())
}

fn tokens(text: &str, cancel: &CancellationToken) -> Result<Vec<(TokenKind, String)>, Cancelled> {
    Ok(lex_with_cancellation(text, cancel)?
        .iter()
        .filter(|token| token.kind != TokenKind::Whitespace)
        .map(|token| {
            (
                token.kind.clone(),
                text[token.span.start..token.span.end].into(),
            )
        })
        .collect())
}

fn shape(
    root: NodeRef<'_>,
    cancel: &CancellationToken,
) -> Result<Vec<(bool, SyntaxKind, String)>, Cancelled> {
    fn visit(
        node: NodeRef<'_>,
        cancel: &CancellationToken,
        shape: &mut Vec<(bool, SyntaxKind, String)>,
    ) -> Result<(), Cancelled> {
        cancel.check()?;
        shape.push((true, node.kind(), String::new()));
        for element in node.elements() {
            match element {
                ElementRef::Node(child) => visit(child, cancel, shape)?,
                ElementRef::Token(token) if token.kind() != SyntaxKind::Whitespace => {
                    shape.push((true, token.kind(), token.text().into()))
                }
                ElementRef::Operator(operator) => {
                    shape.push((true, operator.kind(), operator.text().into()))
                }
                ElementRef::Missing { .. } => unreachable!("formatter rejects malformed source"),
                _ => {}
            }
        }
        shape.push((false, node.kind(), String::new()));
        Ok(())
    }
    let mut shape = Vec::new();
    visit(root, cancel, &mut shape)?;
    Ok(shape)
}
