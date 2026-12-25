//! Insert and reorder imports without detaching authored attributes or comments.

use crate::ide::imports::SourceEdit;
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    span::Span,
};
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
use std::{collections::HashMap, mem};

/// One module in one request. Keep the first usable group per prefix
/// and the line where an independent declaration can be inserted.
pub(super) struct Layout<'a> {
    groups: HashMap<String, usize>,
    line: Option<Line<'a>>,
}

struct Line<'a> {
    at: usize,
    indent: &'a str,
    end: &'a str,
}

impl<'a> Layout<'a> {
    pub(super) fn collect(
        module: ModuleView<'_>,
        source: &'a SourceFile,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        let text = source.text();
        let syntax = module.syntax();
        let body = NodeRef::ModuleBody(syntax.body());
        let mut last = None;
        let mut groups = HashMap::new();
        let mut leading = None;
        let mut first = None;
        for element in body.elements() {
            cancel.check()?;
            match element {
                ElementRef::Token(token) if first.is_none() && comment(token.kind()) => {
                    if token.text().starts_with("//!") {
                        leading = None;
                    } else {
                        leading.get_or_insert(token.span().start);
                    }
                }
                ElementRef::Node(node) => {
                    first.get_or_insert_with(|| leading.unwrap_or(node.body_span().start));
                    if let NodeRef::UseDecl(import) = node {
                        if plain(import)
                            && let Some((prefix, at)) = group_position(import, text)
                        {
                            groups.entry(prefix).or_insert(at);
                        }
                        last = Some(node.body_span());
                    }
                }
                _ => {}
            }
        }
        let line = last
            .and_then(|import| after_import(text, import))
            .or_else(|| first.map(|at| before(text, at)));
        Ok(Self { groups, line })
    }

    pub(super) fn grouped(&self, path: &str) -> Option<SourceEdit> {
        let (prefix, leaf) = path.rsplit_once("::")?;
        let &at = self.groups.get(prefix)?;
        Some(SourceEdit {
            span: Span::new(at, at),
            text: format!(", {leaf}"),
        })
    }

    pub(super) fn standalone(&self, path: &str) -> Option<SourceEdit> {
        Some(self.line.as_ref()?.insert(&format!("use {path};")))
    }
}

fn after_import(text: &str, import: Span) -> Option<Line<'_>> {
    let at = import.end + text[import.end..].find('\n')? + 1;
    let trailing = text[import.end..at].trim();
    let indent = &text[line_start(text, import.start)..import.start];
    ((trailing.is_empty() || trailing.starts_with("//")) && indentation(indent)).then(|| Line {
        at,
        indent,
        end: newline(text),
    })
}

fn before(text: &str, offset: usize) -> Line<'_> {
    let start = line_start(text, offset);
    let indent = &text[start..offset];
    if indentation(indent) {
        Line {
            at: start,
            indent,
            end: newline(text),
        }
    } else {
        Line {
            at: offset,
            indent: "",
            end: " ",
        }
    }
}

impl Line<'_> {
    fn insert(&self, insertion: &str) -> SourceEdit {
        SourceEdit {
            span: Span::new(self.at, self.at),
            text: format!("{}{insertion}{}", self.indent, self.end),
        }
    }
}

pub(super) fn before_item(text: &str, offset: usize, insertion: &str) -> SourceEdit {
    before(text, offset).insert(insertion)
}

fn group_position(import: Ast<'_, UseDecl>, source: &str) -> Option<(String, usize)> {
    let tree = import.tree()?;
    if !matches!(tree.data().suffix, Some(UseSuffix::Group { .. })) {
        return None;
    }
    let path = tree.path()?;
    let at = tree.nested_trees().last()?.body_span().end;
    // A single-line group can accept the new leaf without moving any trivia.
    let span = tree.body_span();
    (!source[span.start..span.end].contains(['\r', '\n'])
        && !NodeRef::UseDecl(import)
            .tokens()
            .any(|token| comment(token.kind())))
    .then(|| {
        (
            path.source_text()
                .chars()
                .filter(|ch| !ch.is_whitespace())
                .collect(),
            at,
        )
    })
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
