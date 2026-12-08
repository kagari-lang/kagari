//! Insert and reorder imports without detaching authored attributes or comments.

use crate::ide::imports::SourceEdit;
use kagari_base::span::Span;
use kagari_sema::db::ModuleView;
use kagari_source::source::SourceFile;
use kagari_syntax::{
    ast::{
        borrow::Ast,
        item::{UseDecl, UseSuffix, VisibilityKind},
        visit::{ElementRef, NodeRef},
    },
    kind::SyntaxKind,
};
use std::mem;

pub(super) fn insert(
    module: ModuleView<'_>,
    source: &SourceFile,
    path: &str,
) -> Option<SourceEdit> {
    let text = source.text();
    let syntax = module.syntax();
    let body = NodeRef::ModuleBody(syntax.body());
    let mut last_import = None;
    let (prefix, leaf) = path.rsplit_once("::")?;
    for node in body.children() {
        if let NodeRef::UseDecl(import) = node {
            if plain(import)
                && let Some(at) = group_position(import, prefix, text)
            {
                return Some(SourceEdit {
                    span: Span::new(at, at),
                    text: format!(", {leaf}"),
                });
            }
            last_import = Some(node.body_span());
        }
    }
    if let Some(import) = last_import
        && let Some(linebreak) = text[import.end..].find('\n')
    {
        let next = import.end + linebreak + 1;
        let trailing = text[import.end..next].trim();
        if trailing.is_empty() || trailing.starts_with("//") {
            let indent = &text[line_start(text, import.start)..import.start];
            if indentation(indent) {
                return Some(SourceEdit {
                    span: Span::new(next, next),
                    text: format!("{indent}use {path};{}", newline(text)),
                });
            }
        }
    }

    let mut leading = None;
    for element in body.elements() {
        match element {
            ElementRef::Token(token)
                if comment(token.kind()) && !token.text().starts_with("//!") =>
            {
                leading.get_or_insert(token.span().start);
            }
            ElementRef::Token(token) if token.text().starts_with("//!") => leading = None,
            ElementRef::Node(node) => {
                let at = leading.unwrap_or(node.body_span().start);
                return Some(before_item(text, at, &format!("use {path};")));
            }
            _ => {}
        }
    }
    None
}

pub(super) fn before_item(text: &str, offset: usize, insertion: &str) -> SourceEdit {
    let start = line_start(text, offset);
    let prefix = &text[start..offset];
    if indentation(prefix) {
        SourceEdit {
            span: Span::new(start, start),
            text: format!("{prefix}{insertion}{}", newline(text)),
        }
    } else {
        SourceEdit {
            span: Span::new(offset, offset),
            text: format!("{insertion} "),
        }
    }
}

fn group_position(import: Ast<'_, UseDecl>, prefix: &str, source: &str) -> Option<usize> {
    let tree = import.tree()?;
    let path = tree.path()?;
    let authored = path
        .source_text()
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .collect::<String>();
    if authored != prefix || !matches!(tree.data().suffix, Some(UseSuffix::Group { .. })) {
        return None;
    }
    let at = tree.nested_trees().last()?.body_span().end;
    // A single-line group can accept the new leaf without moving any trivia.
    let span = tree.body_span();
    (!source[span.start..span.end].contains(['\r', '\n'])
        && !NodeRef::UseDecl(import)
            .tokens()
            .any(|token| comment(token.kind())))
    .then_some(at)
}

fn plain(import: Ast<'_, UseDecl>) -> bool {
    import.visibility() == VisibilityKind::Private
        && NodeRef::UseDecl(import).attributes().next().is_none()
}

fn comment(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::LineComment | SyntaxKind::BlockComment)
}

fn indentation(prefix: &str) -> bool {
    prefix.bytes().all(|byte| matches!(byte, b' ' | b'\t'))
}

fn line_start(source: &str, offset: usize) -> usize {
    source[..offset].rfind('\n').map_or(0, |end| end + 1)
}

fn newline(source: &str) -> &str {
    if source
        .find('\n')
        .is_some_and(|end| end > 0 && source.as_bytes()[end - 1] == b'\r')
    {
        "\r\n"
    } else {
        "\n"
    }
}

pub(super) fn organize(module: ModuleView<'_>, source: &SourceFile) -> Vec<SourceEdit> {
    let text = source.text();
    let syntax = module.syntax();
    let mut runs = Vec::new();
    let mut run = Vec::<Span>::new();
    let mut after_comment = false;
    for element in NodeRef::ModuleBody(syntax.body()).elements() {
        match element {
            ElementRef::Token(token) if token.kind() == SyntaxKind::Whitespace => continue,
            ElementRef::Node(NodeRef::UseDecl(import)) if !after_comment && plain(import) => {
                let span = import.body_span();
                let line_end = text[span.end..]
                    .find('\n')
                    .map_or(text.len(), |rel| span.end + rel);
                let local = indentation(&text[line_start(text, span.start)..span.start])
                    && text[span.end..line_end].trim().is_empty()
                    && !NodeRef::UseDecl(import)
                        .tokens()
                        .any(|token| comment(token.kind()))
                    && !text[span.start..span.end].contains(['\r', '\n']);
                if local {
                    if run
                        .last()
                        .is_some_and(|prev| !text[prev.end..span.start].contains('\n'))
                    {
                        runs.push(mem::take(&mut run));
                    }
                    run.push(span);
                    continue;
                }
            }
            _ => {}
        }
        if !run.is_empty() {
            runs.push(mem::take(&mut run));
        }
        after_comment = matches!(element, ElementRef::Token(token) if comment(token.kind()));
    }
    runs.push(run);
    runs.into_iter()
        .filter_map(|run| sorted_run(text, &run))
        .collect()
}

fn sorted_run(text: &str, run: &[Span]) -> Option<SourceEdit> {
    let first = run.first()?;
    let last = run.last()?;
    let mut lines: Vec<_> = run.iter().map(|span| &text[span.start..span.end]).collect();
    lines.sort_unstable();
    lines.dedup();
    let separator = run.get(1).map_or("", |next| &text[first.end..next.start]);
    let replacement = lines.join(separator);
    (replacement != text[first.start..last.end]).then_some(SourceEdit {
        span: Span::new(first.start, last.end),
        text: replacement,
    })
}
