//! Memoizes coherence comparisons across the roots of one signature snapshot.

use crate::{
    DiagnosticBuffer,
    aggregates::{
        CatalogView,
        candidates::{TypeHead, merge_by, type_head},
        implementations::ImplementationSignature,
    },
    declarations::Declarations,
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{ModuleIdentity, definition::DefinitionId},
    observe,
    span::Span,
};
use kagari_hir::{hir::item::Item, lower::LoweredModule};
use kagari_source::{
    diagnostic::{Diagnostic, DiagnosticKind},
    identity::FileSpan,
};
use kagari_types::ty::{
    matching::{impl_headers_overlap, validate_overlap_header_shape},
    substitution::TypeTransformError,
};
use std::collections::{BTreeMap, HashMap, btree_map::Entry};

#[cfg(test)]
mod tests;

#[derive(Default)]
pub(crate) struct ImplementationOverlapIndex<'a> {
    traits: BTreeMap<&'a DefinitionId, TraitCandidates<'a>>,
}

#[derive(Default)]
struct TraitCandidates<'a> {
    providers: BTreeMap<&'a ModuleIdentity, ProviderCandidates<'a>>,
    // A present entry records all comparisons between these providers: listed
    // pairs overlap; all remaining pairs are disjoint.
    pairs: BTreeMap<[&'a ModuleIdentity; 2], Vec<[usize; 2]>>,
}

#[derive(Default)]
struct ProviderCandidates<'a> {
    rows: Vec<Candidate<'a>>,
    by_head: HashMap<TypeHead, Vec<usize>>,
    wildcard: Vec<usize>,
}

struct Candidate<'a> {
    implementation: &'a ImplementationSignature,
    head: Option<TypeHead>,
    local_span: Span,
    defining_span: Option<FileSpan>,
}

impl<'a> ImplementationOverlapIndex<'a> {
    pub(crate) fn add_module(
        &mut self,
        lowered: &LoweredModule,
        declarations: &Declarations,
        aggregates: &CatalogView<'a>,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        cancel.check()?;
        if declarations.source_unit(lowered).is_none() {
            return Ok(());
        }
        for item in &lowered.module.headers.impls {
            cancel.check()?;
            let Some(implementation) = declarations
                .impl_identity(item.id)
                .and_then(|id| aggregates.implementation_signature(id))
            else {
                continue;
            };
            let local_span = lowered.module.item_site(Item::Impl(item.id)).full;
            self.traits
                .entry(&implementation.trait_type.declaration)
                .or_default()
                .providers
                .entry(implementation.id.module())
                .or_default()
                .push(Candidate {
                    implementation,
                    local_span,
                    defining_span: lowered.source.span(local_span),
                    head: overlap_head(implementation, cancel)?,
                });
        }
        Ok(())
    }

    pub(crate) fn diagnose(
        &mut self,
        visible: &CatalogView<'_>,
        source_span: impl Fn(Span) -> Option<FileSpan>,
        diagnostics: &mut DiagnosticBuffer,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        cancel.check()?;
        let _stage = observe::span("sema.overlap");
        for candidates in self.traits.values_mut() {
            candidates.diagnose(visible, &source_span, diagnostics, cancel)?;
        }
        Ok(())
    }
}

impl TraitCandidates<'_> {
    fn diagnose(
        &mut self,
        visible: &CatalogView<'_>,
        source_span: &impl Fn(Span) -> Option<FileSpan>,
        diagnostics: &mut DiagnosticBuffer,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        let mut reachable = Vec::new();
        let mut by_head: HashMap<&TypeHead, Vec<usize>> = HashMap::new();
        let mut wildcard = Vec::new();
        let mut earlier_indices = Vec::new();
        observe::count("sema.provider_visits", self.providers.len());
        for (&provider, candidates) in &self.providers {
            cancel.check()?;
            if !visible.includes_module(provider) {
                continue;
            }
            // Same-module pairs are checked before the catalog admits the headers.
            // Order by visible provider ordinal even when multiple heads
            // identify the same pair. Skip disjoint heads before memoization.
            earlier_indices.clear();
            if candidates.wildcard.is_empty() {
                earlier_indices.extend_from_slice(&wildcard);
                for head in candidates.by_head.keys() {
                    cancel.check()?;
                    let indices = by_head.entry(head).or_default();
                    earlier_indices.extend_from_slice(indices);
                    indices.push(reachable.len());
                }
                earlier_indices.sort_unstable();
                earlier_indices.dedup();
            } else {
                earlier_indices.extend(0..reachable.len());
                wildcard.push(reachable.len());
            }
            observe::count("sema.pair_probes", earlier_indices.len());
            for &index in &earlier_indices {
                cancel.check()?;
                let (earlier, previous) = reachable[index];
                let overlaps = match self.pairs.entry([earlier, provider]) {
                    Entry::Occupied(entry) => entry.into_mut(),
                    Entry::Vacant(entry) => {
                        observe::count("sema.pair_misses", 1);
                        entry.insert(compare(previous, candidates, cancel)?)
                    }
                };
                for &[left, right] in overlaps.iter() {
                    cancel.check()?;
                    diagnostics.push(overlap_diagnostic(
                        &previous.rows[left],
                        &candidates.rows[right],
                        source_span,
                    ));
                }
            }
            reachable.push((provider, candidates));
        }
        Ok(())
    }
}

fn overlap_head(
    implementation: &ImplementationSignature,
    cancel: &CancellationToken,
) -> Result<Option<TypeHead>, Cancelled> {
    let Some(head) = type_head(&implementation.for_type) else {
        return Ok(None);
    };
    match validate_overlap_header_shape(
        &implementation.for_type,
        &implementation.trait_type.arguments,
        Some(cancel),
    ) {
        Ok(()) => Ok(Some(head)),
        Err(TypeTransformError::Cancelled) => Err(Cancelled),
        // Invalid shapes also return conservative overlap in the owning predicate.
        Err(_) => Ok(None),
    }
}

impl<'a> ProviderCandidates<'a> {
    fn push(&mut self, candidate: Candidate<'a>) {
        let index = self.rows.len();
        if let Some(head) = &candidate.head {
            self.by_head.entry(head.clone()).or_default().push(index);
        } else {
            self.wildcard.push(index);
        }
        self.rows.push(candidate);
    }
}

fn compare(
    previous: &ProviderCandidates<'_>,
    current: &ProviderCandidates<'_>,
    cancel: &CancellationToken,
) -> Result<Vec<[usize; 2]>, Cancelled> {
    let mut overlaps = Vec::new();
    for (right, second) in current.rows.iter().enumerate() {
        cancel.check()?;
        let mut compare_left = |left: usize| -> Result<(), Cancelled> {
            cancel.check()?;
            let a = previous.rows[left].implementation;
            let b = second.implementation;
            observe::count("sema.overlap_comparisons", 1);
            if impl_headers_overlap(
                &a.for_type,
                &a.trait_type.arguments,
                &b.for_type,
                &b.trait_type.arguments,
            ) {
                overlaps.push([left, right]);
            }
            Ok(())
        };
        if let Some(head) = &second.head {
            let exact = previous.by_head.get(head).map_or(&[][..], Vec::as_slice);
            // Both lists are in provider order. Merging here preserves
            // (right, left) diagnostic order without a post-sort.
            for left in merge_by(exact, &previous.wildcard, |index| *index) {
                compare_left(left)?;
            }
        } else {
            for left in 0..previous.rows.len() {
                compare_left(left)?;
            }
        }
    }
    Ok(overlaps)
}

fn overlap_diagnostic(
    first: &Candidate<'_>,
    second: &Candidate<'_>,
    source_span: &impl Fn(Span) -> Option<FileSpan>,
) -> Diagnostic {
    let reason = format!(
        "overlapping implementations in {} and {}",
        first.defining_location(),
        second.defining_location(),
    );
    let diagnostic = Diagnostic::error(DiagnosticKind::InvalidTraitImpl {
        trait_name: first
            .implementation
            .trait_type
            .declaration
            .name()
            .unwrap_or_default()
            .to_owned(),
        type_name: first.implementation.for_type.display_with(&|binder| {
            first
                .implementation
                .generic_params
                .iter()
                .find_map(|param| (&param.identity == binder).then_some(param.name.as_str()))
        }),
        reason,
    });
    // The diagnostic's primary span is relative to the reporting source, not to
    // either dependency. Keep foreign defining locations in the reason instead.
    match [second, first].into_iter().find(|candidate| {
        candidate
            .defining_span
            .is_some_and(|defining| source_span(candidate.local_span) == Some(defining))
    }) {
        Some(local) => diagnostic.with_span(local.local_span),
        None => diagnostic,
    }
}

impl Candidate<'_> {
    fn defining_location(&self) -> String {
        let module = self.implementation.id.module();
        let range = self
            .defining_span
            .map_or(self.local_span, |span| span.range);
        format!("{module} (bytes {}..{})", range.start, range.end)
    }
}
