//! Cheap syntax lenses and separately requested workspace counts.

#[cfg(test)]
mod tests;

use crate::ide::{
    references::WorkspaceQueries,
    symbols::{Symbol, SymbolKind, document_symbols},
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    span::Span,
};
use kagari_sema::analysis::error::AnalysisError;
use kagari_source::{
    identity::{FileId, FileSpan},
    source::SourceFile,
};
use serde::{Deserialize, Serialize};

/// Workspace relation computed only when a lens is resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Relation {
    References,
    Implementations,
}

/// A declaration name and the relation offered there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LensSite {
    pub span: Span,
    pub relation: Relation,
}

/// Lists eligible names in a physical file without preparing semantic facts.
/// Inline module declarations participate, while local declarations remain out.
pub fn sites(
    input: &SourceFile,
    references: bool,
    implementations: bool,
    cancel: &CancellationToken,
) -> Result<Vec<LensSite>, Cancelled> {
    if !references && !implementations {
        return Ok(Vec::new());
    }
    let symbols = document_symbols(input, false, cancel)?;
    let mut output = Vec::new();
    collect(&symbols, references, implementations, cancel, &mut output)?;
    Ok(output)
}

fn collect(
    symbols: &[Symbol],
    references: bool,
    implementations: bool,
    cancel: &CancellationToken,
    output: &mut Vec<LensSite>,
) -> Result<(), Cancelled> {
    for symbol in symbols {
        cancel.check()?;
        let span = symbol.selection_range;
        if references && symbol.kind != SymbolKind::Impl {
            output.push(LensSite {
                span,
                relation: Relation::References,
            });
        }
        if implementations && symbol.kind == SymbolKind::Trait {
            output.push(LensSite {
                span,
                relation: Relation::Implementations,
            });
        }
        if symbol.kind == SymbolKind::Module {
            collect(
                &symbol.children,
                references,
                implementations,
                cancel,
                output,
            )?;
        }
    }
    Ok(())
}

/// Resolves the exact authored site through the retained workspace search.
/// Returned sites are deduplicated physical ranges; the declaration itself is excluded.
pub fn locations(
    queries: &WorkspaceQueries<'_>,
    file: FileId,
    site: LensSite,
    cancel: &CancellationToken,
) -> Result<Vec<FileSpan>, AnalysisError> {
    match site.relation {
        Relation::References => queries.references(file, site.span.start, false, cancel),
        Relation::Implementations => queries.implementations(file, site.span.start, cancel),
    }
}
