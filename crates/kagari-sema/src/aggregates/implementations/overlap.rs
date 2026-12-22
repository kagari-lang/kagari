//! Memoizes coherence comparisons across the roots of one signature snapshot.

use crate::{
    DiagnosticBuffer,
    aggregates::{
        CatalogView,
        candidates::{TypeHead, merge_by, type_head},
        implementations::ImplementationSignature,
    },
    declarations::Declarations,
    language::DERIVABLE,
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{ModuleIdentity, PackageId, definition::DefinitionId},
    observe,
    span::Span,
};
use kagari_hir::{hir::item::Item, lower::LoweredModule};
use kagari_source::{
    diagnostic::{Diagnostic, DiagnosticKind},
    identity::FileSpan,
    source::SourceFile,
};
use kagari_types::ty::{
    Ty,
    matching::{impl_headers_overlap, validate_overlap_header_shape},
    substitution::TypeTransformError,
};
use std::collections::{BTreeMap, HashMap, HashSet, btree_map::Entry};

pub(crate) mod local;
#[cfg(test)]
mod tests;

impl<'a> CatalogView<'a> {
    /// Finds visible implementations of a trait whose receiver may overlap a
    /// checked receiver pattern. This compares receivers across traits for
    /// tooling, ignoring trait arguments and bounds. It does not prove selection.
    pub fn implementations_overlapping_receiver<'probe>(
        &'probe self,
        trait_id: &DefinitionId,
        receiver: &'probe Ty,
        cancel: &'probe CancellationToken,
    ) -> impl Iterator<Item = Result<&'a ImplementationSignature, Cancelled>> + use<'a, 'probe>
    {
        self.trait_implementations(trait_id, Some(receiver), cancel)
            .filter(move |candidate| match candidate {
                Ok(row) => impl_headers_overlap(receiver, &[], &row.for_type, &[]),
                Err(_) => true,
            })
    }
}

#[derive(Default)]
pub(crate) struct ImplementationOverlapIndex<'a> {
    traits: BTreeMap<&'a DefinitionId, TraitCandidates<'a>>,
    clean_packages: HashSet<PackageId>,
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
    authored: usize,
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
        // Installed occurrences can interleave the two origins after reload. Keep
        // authored rows first so local checks need only visit new request rows.
        for id in declarations.implementation_ids() {
            cancel.check()?;
            let Some(implementation) = aggregates.implementation_signature(id) else {
                continue;
            };
            let provider = self
                .traits
                .entry(&implementation.trait_type.declaration)
                .or_default()
                .providers
                .entry(implementation.id.module())
                .or_default();
            let local_span = if let Some(item) = declarations.impl_target(id) {
                provider.authored += 1;
                lowered.module.item_site(Item::Impl(item)).full
            } else {
                declarations
                    .derived_impl(id)
                    .expect("request in inventory")
                    .site
            };
            provider.push(Candidate {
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
        source: &SourceFile,
        declarations: &Declarations,
        diagnostics: &mut DiagnosticBuffer,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        cancel.check()?;
        let _stage = observe::span("sema.overlap");
        // All modules in one package reach the same providers via its hub.
        // Share only a clean result for this frozen index. Conflicts need
        // diagnostics projected onto each reporting source in provider order.
        let package = source.module_identity().package();
        if self.clean_packages.contains(package) {
            if declarations.derived_impls().next().is_none() {
                return Ok(());
            }
            let mut protocols = DERIVABLE.map(|protocol| visible.protocol(protocol));
            protocols.sort_unstable();
            for id in protocols.into_iter().flatten() {
                if let Some(local) = self
                    .traits
                    .get(id)
                    .and_then(|c| c.providers.get(source.module_identity()))
                {
                    local.diagnose_local(source, diagnostics, cancel)?;
                }
            }
            return Ok(());
        }
        let before = diagnostics.len();
        for candidates in self.traits.values_mut() {
            cancel.check()?;
            candidates.diagnose(visible, source, diagnostics, cancel)?;
        }
        if diagnostics.len() == before {
            self.clean_packages.insert(package.clone());
        }
        Ok(())
    }
}

impl TraitCandidates<'_> {
    fn diagnose(
        &mut self,
        visible: &CatalogView<'_>,
        source: &SourceFile,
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
            if provider == source.module_identity() {
                candidates.diagnose_local(source, diagnostics, cancel)?;
            }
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
                        source,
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

    fn diagnose_local(
        &self,
        source: &SourceFile,
        diagnostics: &mut DiagnosticBuffer,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        // The authored surface already rejected conflicting handwritten headers.
        for right in self.authored..self.rows.len() {
            let second = &self.rows[right];
            self.compare_before(second, right, cancel, |left| {
                let first = &self.rows[left];
                diagnostics
                    .push(overlap_diagnostic(first, second, source).with_related(first.local_span));
            })?;
        }
        Ok(())
    }

    fn compare_before(
        &self,
        second: &Candidate<'_>,
        end: usize,
        cancel: &CancellationToken,
        mut report: impl FnMut(usize),
    ) -> Result<(), Cancelled> {
        cancel.check()?;
        let mut compare_left = |left: usize| -> Result<(), Cancelled> {
            cancel.check()?;
            let a = self.rows[left].implementation;
            let b = second.implementation;
            observe::count("sema.overlap_comparisons", 1);
            if impl_headers_overlap(
                &a.for_type,
                &a.trait_type.arguments,
                &b.for_type,
                &b.trait_type.arguments,
            ) {
                report(left);
            }
            Ok(())
        };
        if let Some(head) = &second.head {
            let exact = self.by_head.get(head).map_or(&[][..], Vec::as_slice);
            // Both lists are in provider order. Merging here preserves
            // (right, left) diagnostic order without a post-sort.
            for left in merge_by(exact, &self.wildcard, |index| *index) {
                if left >= end {
                    break;
                }
                compare_left(left)?;
            }
        } else {
            for left in 0..end {
                compare_left(left)?;
            }
        }
        Ok(())
    }
}

fn compare(
    previous: &ProviderCandidates<'_>,
    current: &ProviderCandidates<'_>,
    cancel: &CancellationToken,
) -> Result<Vec<[usize; 2]>, Cancelled> {
    let mut overlaps = Vec::new();
    for (right, second) in current.rows.iter().enumerate() {
        previous.compare_before(second, previous.rows.len(), cancel, |left| {
            overlaps.push([left, right]);
        })?;
    }
    Ok(overlaps)
}

fn overlap_diagnostic(
    first: &Candidate<'_>,
    second: &Candidate<'_>,
    source: &SourceFile,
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
            .is_some_and(|defining| source.span(candidate.local_span) == Some(defining))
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
