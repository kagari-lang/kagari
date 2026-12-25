use std::cmp::Reverse;

use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    span::Span,
};
use kagari_source::{line_index::PositionEncoding, source::SourceFile};
use kagari_syntax::{
    ast::{
        item::VisibilityKind,
        visit::{ElementRef, LexicalToken, NodeRef},
    },
    kind::SyntaxKind,
    parser::Parse,
};

use super::{Fold, FoldKind};

pub(super) fn collect(parsed: &Parse, cancel: &CancellationToken) -> Result<Vec<Fold>, Cancelled> {
    let source = parsed.source();
    let mut folds = Vec::new();
    let module = parsed.module();
    let mut imports: Option<ImportRun> = None;
    // Syntax diagnostics are emitted at the parser cursor. Advance through
    // them once, in the same physical order as the import declarations.
    let mut errors = parsed
        .diagnostics()
        .iter()
        .filter_map(|d| d.span)
        .peekable();
    NodeRef::from(module.body()).visit(&mut |node| {
        if cancel.check().is_err() {
            return false;
        }
        if let NodeRef::UseDecl(item) = node {
            let span = item.body_span();
            // A missing terminator on the previous item can point at this
            // item's first token. The previous item has no written semicolon.
            while errors.next_if(|e| e.start <= span.start).is_some() {}
            if item.data().terminator.as_ref().is_some()
                && node.attributes().next().is_none()
                && errors.peek().is_none_or(|e| e.start >= span.end)
            {
                let visibility = item.visibility();
                if let Some(run) = &mut imports
                    && run.visibility == visibility
                    && adjacent(&source.text()[run.span.end..span.start])
                {
                    run.span.end = span.end;
                    run.grouped = true;
                } else {
                    finish_imports(
                        &mut folds,
                        imports.replace(ImportRun {
                            span,
                            visibility,
                            grouped: false,
                        }),
                    );
                }
            }
        }
        if let Some(fold) = syntax_fold(node) {
            push_multiline(source, &mut folds, fold);
        }
        true
    });
    finish_imports(&mut folds, imports);
    collect_comments(parsed, &mut folds, cancel)?;
    folds.sort_unstable_by_key(|fold| (fold.span.start, Reverse(fold.span.end)));
    folds.dedup();
    cancel.check()?;
    Ok(folds)
}

struct ImportRun {
    span: Span,
    visibility: VisibilityKind,
    grouped: bool,
}

fn adjacent(gap: &str) -> bool {
    gap.trim().is_empty() && gap.bytes().filter(|&byte| byte == b'\n').count() == 1
}

fn finish_imports(folds: &mut Vec<Fold>, run: Option<ImportRun>) {
    if let Some(run) = run.filter(|run| run.grouped) {
        folds.push(Fold {
            span: run.span,
            kind: FoldKind::Imports,
        });
    }
}

fn syntax_fold(node: NodeRef<'_>) -> Option<Fold> {
    let kind = match node {
        NodeRef::MatchArm(_) => {
            return Some(Fold {
                span: node.body_span(),
                kind: FoldKind::Region,
            });
        }
        NodeRef::UseTreeList(list) if list.data().close.as_ref().is_some() => FoldKind::Imports,
        NodeRef::ModuleBody(body) if body.data().close.as_ref()?.as_ref().is_some() => {
            FoldKind::Region
        }
        NodeRef::FieldList(list) if list.data().close.as_ref().is_some() => FoldKind::Region,
        NodeRef::VariantList(list) if list.data().close.as_ref().is_some() => FoldKind::Region,
        NodeRef::NamedPayload(payload) if payload.data().close.as_ref().is_some() => {
            FoldKind::Region
        }
        NodeRef::BlockExpr(block) if block.data().close.as_ref().is_some() => FoldKind::Region,
        NodeRef::MatchArmList(list) if list.data().close.as_ref().is_some() => FoldKind::Region,
        NodeRef::TraitDef(definition) if definition.data().close.as_ref().is_some() => {
            FoldKind::Region
        }
        NodeRef::ImplBlock(implementation) if implementation.data().close.as_ref().is_some() => {
            FoldKind::Region
        }
        _ => return None,
    };
    let close = node
        .last_token()
        .filter(|token| token.kind() == SyntaxKind::RBrace)?;
    let open = match node {
        NodeRef::TraitDef(definition) => {
            definition.data().open.as_ref()?;
            member_open(node)
        }
        NodeRef::ImplBlock(implementation) => {
            implementation.data().open.as_ref()?;
            member_open(node)
        }
        _ => node
            .first_token()
            .filter(|token| token.kind() == SyntaxKind::LBrace),
    }?;
    Some(Fold {
        span: Span::new(open.span().end, close.span().start),
        kind,
    })
}

fn member_open(node: NodeRef<'_>) -> Option<LexicalToken<'_>> {
    node.elements()
        .into_iter()
        .find_map(|element| match element {
            ElementRef::Token(token) if token.kind() == SyntaxKind::LBrace => Some(token),
            _ => None,
        })
}

fn collect_comments(
    parsed: &Parse,
    folds: &mut Vec<Fold>,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    let source = parsed.source();
    let text = source.text();
    let mut run: Option<Span> = None;
    for token in parsed.tokens() {
        cancel.check()?;
        let span = token.span();
        match token.kind() {
            SyntaxKind::LineComment
                if text[..span.start]
                    .rsplit('\n')
                    .next()
                    .is_some_and(|line| line.trim().is_empty()) =>
            {
                if let Some(previous) = &mut run {
                    let gap = &text[previous.end..span.start];
                    if adjacent(gap) {
                        previous.end = span.end;
                        continue;
                    }
                }
                finish_comment(source, folds, run.replace(span));
            }
            SyntaxKind::Whitespace => {}
            kind => {
                finish_comment(source, folds, run.take());
                if kind == SyntaxKind::BlockComment {
                    finish_comment(source, folds, Some(span));
                }
            }
        }
    }
    finish_comment(source, folds, run);
    Ok(())
}

fn finish_comment(source: &SourceFile, folds: &mut Vec<Fold>, span: Option<Span>) {
    if let Some(span) = span {
        push_multiline(
            source,
            folds,
            Fold {
                span,
                kind: FoldKind::Comment,
            },
        );
    }
}

fn push_multiline(source: &SourceFile, folds: &mut Vec<Fold>, fold: Fold) {
    let start = source.position(fold.span.start, PositionEncoding::Utf8);
    let end = source.position(fold.span.end, PositionEncoding::Utf8);
    if matches!((start, end), (Some(start), Some(end)) if start.line < end.line) {
        folds.push(fold);
    }
}
