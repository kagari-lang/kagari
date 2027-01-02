//! Pure lossless typed-AST formatting with separate syntax, comment and layout owners.
//! No filesystem operations or semantic analysis occur in this crate.

mod comma;
mod comments;
mod layout;
mod preserve;
mod range;
mod syntax;
#[cfg(test)]
mod tests;

use crate::{comments::Comments, range::recovery};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    span::Span,
};
use kagari_source::{presentation::DiagnosticRecord, source::SourceFile};
use kagari_syntax::{
    ast::visit::NodeRef,
    kind::SyntaxKind,
    parser::{Parse, ParseOptions, parse},
};
use serde::Deserialize;

/// Layout choices; width is a target and never splits literal or comment text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Options {
    pub indent_style: IndentStyle,
    pub indent_width: usize,
    pub max_width: usize,
    pub newline: Newline,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            indent_style: IndentStyle::Spaces,
            indent_width: 4,
            max_width: 100,
            newline: Newline::Preserve,
        }
    }
}

/// Indentation for layout-generated leading whitespace. The indent width is
/// also the visual tab-stop width used for fit decisions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IndentStyle {
    #[default]
    Spaces,
    Tabs,
}

/// Line endings inserted for layout; literal and comment spelling is preserved.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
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

/// Formats one captured source, verifying changed text against its original parse.
/// Syntax errors retain original revision-bound diagnostics. Semantic errors are
/// irrelevant to formatting. Cancellation and failed preservation return no text.
pub fn format(
    source: &SourceFile,
    options: Options,
    cancel: &CancellationToken,
) -> Result<String, FormatError> {
    let parsed = parse_input(source, options, cancel)?;
    if !parsed.diagnostics().is_empty() {
        return Err(diagnostics(&parsed));
    }
    let module = parsed.module();
    let root = NodeRef::ModuleBody(module.body());
    let attached = Comments::collect(&parsed, cancel)?;
    let doc = syntax::document(root, &attached, cancel)?;
    let output = layout::print(&doc, options, newline(source, options), cancel)?;
    if output == source.text() {
        cancel.check()?;
        return Ok(output);
    }
    let output = SourceFile::new(source.name(), output);
    preserve::verify(&parsed, &output, None, cancel)?;
    Ok(output.into_text())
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
/// Invalid UTF-8 or CRLF boundaries and invalid formatting options return errors.
/// In otherwise malformed source a single complete top-level item before an
/// independently malformed sibling can be formatted. Refused selections return
/// diagnostics on `source`. Changed text must preserve its lexical and typed
/// grammar contract and the original recovery outside the edit.
pub fn format_range(
    source: &SourceFile,
    byte_range: Span,
    options: Options,
    cancel: &CancellationToken,
) -> Result<Option<RangeEdit>, FormatError> {
    format_selected_range(source, byte_range, None, options, cancel)
}

/// Restricts [`format_range`] to one small, complete unit ending at a typed
/// `;` or `}`. `caret` is the UTF-8 byte offset immediately after the token.
/// Malformed input or an unsafe trigger yields no edit. Like explicit range
/// formatting, this parses the physical file and verifies the entire result.
pub fn format_on_type(
    source: &SourceFile,
    caret: usize,
    options: Options,
    cancel: &CancellationToken,
) -> Result<Option<RangeEdit>, FormatError> {
    cancel.check()?;
    let Some(start) = caret.checked_sub(1) else {
        return Ok(None);
    };
    let trigger = match source.text().as_bytes().get(start) {
        Some(b';') => SyntaxKind::Semi,
        Some(b'}') => SyntaxKind::RBrace,
        _ => return Ok(None),
    };
    format_selected_range(
        source,
        Span::new(start, caret),
        Some(trigger),
        options,
        cancel,
    )
}

fn format_selected_range(
    source: &SourceFile,
    byte_range: Span,
    trigger: Option<SyntaxKind>,
    options: Options,
    cancel: &CancellationToken,
) -> Result<Option<RangeEdit>, FormatError> {
    let text = source.text();
    if text.get(byte_range.start..byte_range.end).is_none()
        || [byte_range.start, byte_range.end]
            .into_iter()
            .any(|offset| splits_crlf(text, offset))
    {
        return Err(FormatError::InvalidRange);
    }
    let parsed = parse_input(source, options, cancel)?;
    // Recovery may widen a selection to the enclosing top-level item. That
    // proof is appropriate for explicit selections, never a typing trigger.
    if trigger.is_some() && !parsed.diagnostics().is_empty() {
        return Ok(None);
    }
    let module = parsed.module();
    let root = NodeRef::ModuleBody(module.body());
    let comments = Comments::collect(&parsed, cancel)?;
    let (fragment, recovery) = if parsed.diagnostics().is_empty() {
        let Some(fragment) = range::find(root, byte_range, &comments, cancel)? else {
            cancel.check()?;
            return Ok(None);
        };
        (fragment, None)
    } else {
        let Some((fragment, recovery)) =
            recovery::find(root, byte_range, &comments, parsed.diagnostics(), cancel)?
        else {
            cancel.check()?;
            return Err(diagnostics(&parsed));
        };
        (fragment, Some(recovery))
    };
    if let Some(kind) = trigger
        && !fragment.accepts_trigger(kind, byte_range, cancel)?
    {
        return Ok(None);
    }
    let doc = syntax::fragment(fragment.owner, &fragment.elements, &comments, cancel)?;
    let range = fragment.span;
    let prefix = text[..range.start]
        .rsplit(['\r', '\n'])
        .next()
        .unwrap_or("");
    let Some(replacement) = layout::print_fragment(
        &doc,
        options,
        newline(source, options),
        prefix,
        trigger.map(|_| range::TYPING_BUDGET),
        cancel,
    )?
    else {
        return Ok(None);
    };
    if replacement == text[range.start..range.end] {
        cancel.check()?;
        return Ok(None);
    }
    let output_end = range
        .start
        .checked_add(replacement.len())
        .ok_or(FormatError::Preservation)?;
    let output_len = output_end
        .checked_add(text.len() - range.end)
        .ok_or(FormatError::Preservation)?;
    let mut output = String::with_capacity(output_len);
    output.push_str(&text[..range.start]);
    output.push_str(&replacement);
    output.push_str(&text[range.end..]);
    preserve::verify(
        &parsed,
        &SourceFile::new(source.name(), output),
        recovery.as_ref().map(|proof| (proof, output_end)),
        cancel,
    )?;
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
    Ok(parse(source, ParseOptions::default(), cancel)?)
}

fn diagnostics(parsed: &Parse) -> FormatError {
    FormatError::Diagnostics(
        parsed
            .diagnostics()
            .iter()
            .map(|diagnostic| DiagnosticRecord::from_diagnostic(diagnostic, parsed.source()))
            .collect(),
    )
}

fn splits_crlf(text: &str, offset: usize) -> bool {
    offset > 0
        && text.as_bytes().get(offset) == Some(&b'\n')
        && text.as_bytes()[offset - 1] == b'\r'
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
