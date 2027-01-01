//! Render agreed semantic candidates using the editor's insertion contract.

use super::check_cancel;
use crate::language::range;
use kagari_analyzer::ide::completion::{
    CallParameters, InsertionStyle,
    postfix::{Operation, PostfixPlan},
};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_source::source::SourceFile;
use lsp_types::{
    CompletionItemLabelDetails, CompletionTextEdit, InsertTextFormat, Range, TextEdit,
};
use std::fmt::Write;

pub(super) fn primary_edit(
    range: Range,
    spelling: &str,
    snippet: Option<String>,
) -> (CompletionTextEdit, InsertTextFormat) {
    let (text, format) = match snippet {
        Some(text) => (text, InsertTextFormat::SNIPPET),
        None => (spelling.to_owned(), InsertTextFormat::PLAIN_TEXT),
    };
    (CompletionTextEdit::Edit(TextEdit::new(range, text)), format)
}

pub(super) fn postfix(
    input: &SourceFile,
    plan: &PostfixPlan,
    replacement: Span,
    adjusts_indentation: bool,
) -> Option<(String, TextEdit)> {
    let operand = plan.operand.range;
    if input.span(operand)? != plan.operand || plan.suffix != replacement {
        return None;
    }
    let deletion = TextEdit::new(range(input, plan.deletion())?, String::new());
    let source = input.text().get(operand.start..operand.end)?;
    let mut snippet = String::new();
    match &plan.operation {
        Operation::If => snippet.push_str("if "),
        Operation::For(_) => snippet.push_str("for _ in "),
        Operation::Match(_) => snippet.push_str("match "),
        Operation::Not => snippet.push('!'),
        Operation::Return => snippet.push_str("return "),
        Operation::Val(name) => write!(snippet, "val ${{1:{name}}} = ").expect("write to String"),
        Operation::Var(name) => write!(snippet, "var ${{1:{name}}} = ").expect("write to String"),
    }
    escape(&mut snippet, source);
    if let Operation::Match(plan) = &plan.operation {
        if let Some(arms) = plan.arms() {
            let newline = line_break(input, operand.start, adjusts_indentation);
            snippet.push_str(" {");
            for arm in arms {
                snippet.push_str(&newline);
                snippet.push_str("    ");
                escape(&mut snippet, arm);
                snippet.push(',');
            }
            snippet.push_str(&newline);
            snippet.push_str("}$0");
        } else {
            snippet.push_str(" { $0 }");
        }
    } else if matches!(plan.operation, Operation::If | Operation::For(_)) {
        let newline = line_break(input, operand.start, adjusts_indentation);
        snippet.push_str(" {");
        snippet.push_str(&newline);
        snippet.push_str("    $0");
        snippet.push_str(&newline);
        snippet.push('}');
    } else {
        if plan.needs_semicolon() {
            snippet.push(';');
        }
        snippet.push_str("$0");
    }
    Some((snippet, deletion))
}

pub(super) fn call(
    spelling: &str,
    style: InsertionStyle,
    first: &CallParameters,
    cancel: &CancellationToken,
) -> Result<String, String> {
    let arity = first.arity();
    let mut text = String::new();
    escape(&mut text, spelling);
    text.push('(');
    if style == InsertionStyle::Parentheses {
        if arity > 0 {
            text.push_str("$1");
        }
    } else {
        let names = match first {
            CallParameters::Named(names) => names.as_slice(),
            CallParameters::Positional(_) => &[],
        };
        argument_stops(&mut text, arity, names, cancel)?;
    }
    text.push_str(")$0");
    Ok(text)
}

pub(super) fn type_arguments(
    spelling: &str,
    arity: usize,
    cancel: &CancellationToken,
) -> Result<String, String> {
    let mut text = String::new();
    escape(&mut text, spelling);
    text.push('<');
    argument_stops(&mut text, arity, &[], cancel)?;
    text.push_str(">$0");
    Ok(text)
}

fn argument_stops(
    text: &mut String,
    arity: usize,
    names: &[String],
    cancel: &CancellationToken,
) -> Result<(), String> {
    for index in 0..arity {
        check_cancel(cancel)?;
        if index != 0 {
            text.push_str(", ");
        }
        if let Some(name) = names.get(index)
            && !name.is_empty()
            && name != "_"
        {
            write!(text, "${{{}:", index + 1).expect("write to String");
            escape(text, name);
            text.push('}');
        } else {
            write!(text, "${}", index + 1).expect("write to String");
        }
    }
    Ok(())
}

fn escape(snippet: &mut String, text: &str) {
    for ch in text.chars() {
        if matches!(ch, '\\' | '$' | '}') {
            snippet.push('\\');
        }
        snippet.push(ch);
    }
}

pub(super) fn signature(detail: &str) -> Option<CompletionItemLabelDetails> {
    Some(CompletionItemLabelDetails {
        detail: Some(detail.strip_prefix("fn")?.to_owned()),
        description: None,
    })
}

pub(super) fn line_break(input: &SourceFile, offset: usize, adjusts_indentation: bool) -> String {
    let (previous, line) = input.text()[..offset]
        .rsplit_once('\n')
        .unwrap_or(("", &input.text()[..offset]));
    let crlf = input.text()[offset..].split_once('\n').map_or_else(
        || previous.ends_with('\r'),
        |(rest, _)| rest.ends_with('\r'),
    );
    let mut newline = if crlf { "\r\n" } else { "\n" }.to_owned();
    // With AdjustIndentation the client owns the leading whitespace.
    if !adjusts_indentation {
        newline.push_str(&line[..line.len() - line.trim_start_matches([' ', '\t']).len()]);
    }
    newline
}

#[cfg(test)]
mod tests {
    use super::{CallParameters, InsertionStyle, call};

    #[test]
    fn escape_shared_names_and_leave_anonymous_stops_empty() {
        let names = CallParameters::Named(vec![r"value$}\".into(), String::new()]);
        assert_eq!(
            call(
                "pair",
                InsertionStyle::Arguments,
                &names,
                &Default::default()
            )
            .unwrap(),
            r"pair(${1:value\$\}\\}, $2)$0"
        );
    }
}
