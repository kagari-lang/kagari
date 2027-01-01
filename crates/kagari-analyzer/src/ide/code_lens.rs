//! Cheap syntax lenses and separately requested workspace counts.

#[cfg(test)]
mod tests;

use crate::ide::{
    references::WorkspaceQueries,
    symbols::{Symbol, SymbolKind, parsed_symbols},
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
use kagari_syntax::{
    ast::{selection::test_only, views::ItemView},
    parser::{Parse, ParseOptions, parse},
};
use serde::{Deserialize, Serialize};

/// Workspace relation computed only when a lens is resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Relation {
    References,
    Implementations,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Runnable {
    Run,
    Debug,
    RunTests,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LensKind {
    Navigation(Relation),
    Runnable(Runnable),
}

/// Actions admitted for the current document and client.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct LensOptions {
    pub references: bool,
    pub implementations: bool,
    pub run: bool,
    pub debug: bool,
    pub run_tests: bool,
}

impl LensOptions {
    pub fn allows(self, kind: LensKind) -> bool {
        match kind {
            LensKind::Navigation(Relation::References) => self.references,
            LensKind::Navigation(Relation::Implementations) => self.implementations,
            LensKind::Runnable(Runnable::Run) => self.run,
            LensKind::Runnable(Runnable::Debug) => self.debug,
            LensKind::Runnable(Runnable::RunTests) => self.run_tests,
        }
    }
}

/// A physical anchor and the operation offered there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LensSite {
    pub span: Span,
    pub kind: LensKind,
}

/// Lists eligible names in a physical file without preparing semantic facts.
/// Inline module declarations participate, while local declarations remain out.
pub fn sites(
    input: &SourceFile,
    options: LensOptions,
    cancel: &CancellationToken,
) -> Result<Vec<LensSite>, Cancelled> {
    let mut output = Vec::new();
    if options.run_tests {
        // The package, not a particular test or even a main, is the unit of execution.
        output.push(LensSite {
            span: Span::new(0, 0),
            kind: LensKind::Runnable(Runnable::RunTests),
        });
    }
    let navigation = options.references || options.implementations;
    if !navigation && !options.run && !options.debug {
        return Ok(output);
    }
    let parsed = parse(input, ParseOptions::default(), cancel)?;
    if (options.run || options.debug)
        && let Some(span) = entry(&parsed, cancel)?
    {
        for action in [Runnable::Run, Runnable::Debug] {
            let kind = LensKind::Runnable(action);
            if options.allows(kind) {
                output.push(LensSite { span, kind });
            }
        }
    }
    if navigation {
        let symbols = parsed_symbols(&parsed, false, cancel)?;
        collect(
            &symbols,
            options.references,
            options.implementations,
            cancel,
            &mut output,
        )?;
    }
    Ok(output)
}

// Match the production entry shape without checking bodies or compiling the package.
fn entry(parsed: &Parse, cancel: &CancellationToken) -> Result<Option<Span>, Cancelled> {
    if !parsed.diagnostics().is_empty() {
        return Ok(None);
    }
    let mut entry = None;
    for item in parsed.module().items() {
        cancel.check()?;
        let ItemView::FnDef(function) = item else {
            continue;
        };
        let Some(name) = function.name().filter(|name| name.source_text() == "main") else {
            continue;
        };
        if test_only(item) {
            continue;
        }
        if entry.is_some()
            || function.is_native()
            || function.body().is_none()
            || function.generic_params().is_some()
            || function.param_list().params().next().is_some()
        {
            return Ok(None);
        }
        entry = Some(name.body_span());
    }
    Ok(entry)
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
                kind: LensKind::Navigation(Relation::References),
            });
        }
        if implementations && symbol.kind == SymbolKind::Trait {
            output.push(LensSite {
                span,
                kind: LensKind::Navigation(Relation::Implementations),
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
    span: Span,
    relation: Relation,
    cancel: &CancellationToken,
) -> Result<Vec<FileSpan>, AnalysisError> {
    match relation {
        Relation::References => queries.references(file, span.start, false, cancel),
        Relation::Implementations => queries.implementations(file, span.start, cancel),
    }
}
