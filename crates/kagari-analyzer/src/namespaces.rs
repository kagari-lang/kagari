use crate::{
    navigation::{NavigationIndex, NavigationTarget},
    snapshot::SnapshotQueries,
};
use kagari_base::cancellation::CancellationToken;
use kagari_base::span::Span;
use kagari_hir::imports::{BindingOrigin, ImportKind, catalog::LookupHit};
use kagari_sema::{analysis::error::AnalysisError, db::ModuleView};
use kagari_source::identity::FileId;
use std::collections::hash_map::Entry;

impl SnapshotQueries<'_> {
    /// Returns the unique selected target; dual-category import sites have no single answer.
    pub fn source_target_at(
        &self,
        file: FileId,
        offset: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<NavigationTarget>, AnalysisError> {
        let mut hits = self.source_targets_at(file, offset, cancel)?.into_iter();
        Ok(hits.next().filter(|_| hits.next().is_none()))
    }

    /// Returns every selected category at the most specific physical source site.
    /// A named import can select both Type and Value, preserving each target's origins.
    pub fn source_targets_at(
        &self,
        file: FileId,
        offset: usize,
        cancel: &CancellationToken,
    ) -> Result<Vec<NavigationTarget>, AnalysisError> {
        let Some(analysis) = self.analysis_at(file, offset) else {
            return Ok(vec![]);
        };
        let mut indexes = self.navigation.borrow_mut();
        let navigation = match indexes.entry(analysis.source().id()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(NavigationIndex::build(analysis, cancel)?),
        };
        selected_targets(analysis, navigation.hits(), offset, cancel)
    }
}

pub(crate) fn selected_targets(
    module: ModuleView<'_>,
    hits: &[(Span, LookupHit)],
    offset: usize,
    cancel: &CancellationToken,
) -> Result<Vec<NavigationTarget>, AnalysisError> {
    let sites = hits
        .iter()
        .map(|(span, hit)| (*span, hit))
        .filter(|(span, _)| span.start <= offset && offset < span.end)
        .collect::<Vec<_>>();
    if let Some(length) = sites.iter().map(|(span, _)| span.end - span.start).min() {
        let mut hits: Vec<NavigationTarget> = Vec::new();
        for (span, hit) in sites {
            cancel.check()?;
            if span.end - span.start != length {
                continue;
            }
            if let Some(previous) = hits.iter_mut().find(|previous| {
                previous.namespace == hit.namespace && previous.target == hit.target
            }) {
                for origin in &hit.via {
                    if !previous.via.contains(origin) {
                        previous.via.push(origin.clone());
                    }
                }
            } else {
                hits.push(NavigationTarget::from(hit));
            }
        }
        return Ok(hits);
    }

    let Some(directive) = module
        .names()
        .imports
        .directives
        .iter()
        .filter_map(|directive| {
            let span = directive.span?.range;
            (span.start <= offset && offset < span.end).then_some((directive, span))
        })
        .min_by_key(|(_, span)| span.end - span.start)
        .map(|(directive, _)| directive)
    else {
        return Ok(vec![]);
    };
    Ok(directive
        .resolution
        .targets()
        .map(|target| NavigationTarget {
            namespace: target.namespace(),
            target: *target,
            via: vec![match directive.kind {
                ImportKind::Named { .. } => BindingOrigin::NamedImport(directive.id),
                ImportKind::Glob => BindingOrigin::GlobImport(directive.id),
            }],
        })
        .collect())
}
