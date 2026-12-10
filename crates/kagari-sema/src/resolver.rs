//! Body lexical resolution over the shared module namespace graph.

use crate::semantic::selection::BodySelection;
use crate::{
    AnalysisResult,
    analysis::error::AnalysisError,
    resolver::{resolve::BodyResolver, resolved::ResolvedNames},
};
use kagari_base::cancellation::CancellationToken;
use kagari_hir::{
    imports::{ModuleGraph, collect::collect_declarations},
    lower::LoweredModule,
};

pub(crate) mod resolve;
pub mod resolved;

/// Resolves all bodies of one lowering without installed native providers.
///
/// This convenience entrypoint builds a single-module import graph and retains
/// declaration/import diagnostics. It neither installs foundation modules nor
/// performs type checking; use analysis snapshots for a complete source input set.
pub fn resolve_names(
    lowered: &LoweredModule,
) -> Result<AnalysisResult<ResolvedNames>, AnalysisError> {
    let cancel = CancellationToken::default();
    let graph = ModuleGraph::build([lowered], &cancel)?;
    let unit = graph
        .catalog
        .unit_for_lowering(lowered)
        .expect("indexed source module");
    let imports = graph.imports_for(&unit).unwrap().clone();
    let (declarations, diagnostics) =
        collect_declarations(lowered, imports, graph.catalog, &cancel);
    let facts = BodyResolver::constants(&lowered.module, &declarations, &cancel)?
        .finish(BodySelection::All)?;
    Ok(AnalysisResult { facts, diagnostics })
}
