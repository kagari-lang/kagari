//! Render agreed semantic candidates using the editor's insertion contract.

use super::check_cancel;
use crate::state::CallableSnippets;
use kagari_analyzer::ide::completion::CallParameters;
use kagari_base::cancellation::CancellationToken;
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

pub(super) fn call<'a>(
    spelling: &str,
    mode: CallableSnippets,
    mut owners: impl Iterator<Item = Option<&'a CallParameters>> + Clone,
    cancel: &CancellationToken,
) -> Result<Option<String>, String> {
    if mode == CallableSnippets::None {
        return Ok(None);
    }
    let Some(Some(first)) = owners.next() else {
        return Ok(None);
    };
    let arity = first.arity();
    let agrees = |params: &CallParameters| match mode {
        CallableSnippets::AddParentheses => (params.arity() == 0) == (arity == 0),
        CallableSnippets::FillArguments => params.arity() == arity,
        CallableSnippets::None => false,
    };
    if !owners.clone().all(|owner| owner.is_some_and(agrees)) {
        return Ok(None);
    }
    let mut text = String::new();
    escape(&mut text, spelling);
    text.push('(');
    if mode == CallableSnippets::AddParentheses {
        if arity > 0 {
            text.push_str("$1");
        }
    } else {
        for index in 0..arity {
            check_cancel(cancel)?;
            if index != 0 {
                text.push_str(", ");
            }
            // A disagreement about names need not lose a shared tab stop.
            if let CallParameters::Named(names) = first
                && let Some(name) = names.get(index)
                && !name.is_empty() && name != "_"
                && owners.clone().all(|other| matches!(other, Some(CallParameters::Named(args)) if &args[index] == name))
            {
                write!(text, "${{{}:", index + 1).expect("write to String");
                escape(&mut text, name);
                text.push('}');
            } else {
                write!(text, "${}", index + 1).expect("write to String");
            }
        }
    }
    text.push_str(")$0");
    Ok(Some(text))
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
    use super::{CallParameters, CallableSnippets::FillArguments, call};

    #[test]
    fn argument_edits_require_agreed_arity_and_escape_only_shared_names() {
        let render = |second: Option<CallParameters>| {
            let first = CallParameters::Named(vec![r"value$}\".into(), "ready".into()]);
            call(
                "pair",
                FillArguments,
                [Some(&first), second.as_ref()].into_iter(),
                &Default::default(),
            )
            .unwrap()
        };
        let other = CallParameters::Named(vec![r"value$}\".into(), "flag".into()]);
        assert_eq!(
            render(Some(other)).as_deref(),
            Some(r"pair(${1:value\$\}\\}, $2)$0")
        );
        assert_eq!(render(Some(CallParameters::Positional(1))), None);
        assert_eq!(render(None), None);
    }
}
