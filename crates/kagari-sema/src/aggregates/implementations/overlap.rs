//! Memoizes coherence comparisons across the roots of one signature snapshot.

use crate::{
    DiagnosticBuffer,
    aggregates::{AggregateCatalog, implementations::ImplementationSignature},
    declarations::Declarations,
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{ModuleIdentity, definition::DefinitionId},
    span::Span,
};
use kagari_hir::{hir::item::Item, lower::LoweredModule};
use kagari_source::{
    diagnostic::{Diagnostic, DiagnosticKind},
    identity::FileSpan,
};
use kagari_types::ty::matching::impl_headers_overlap;
use std::collections::{BTreeMap, btree_map::Entry};

#[derive(Default)]
pub(crate) struct ImplementationOverlapIndex<'a> {
    traits: BTreeMap<&'a DefinitionId, TraitCandidates<'a>>,
}

#[derive(Default)]
struct TraitCandidates<'a> {
    providers: BTreeMap<&'a ModuleIdentity, Vec<Candidate<'a>>>,
    // A present entry records all comparisons between these providers: listed
    // pairs overlap; all remaining pairs are disjoint.
    pairs: BTreeMap<[&'a ModuleIdentity; 2], Vec<[usize; 2]>>,
}

struct Candidate<'a> {
    implementation: &'a ImplementationSignature,
    local_span: Span,
    defining_span: Option<FileSpan>,
}

impl<'a> ImplementationOverlapIndex<'a> {
    pub(crate) fn add_module(
        &mut self,
        lowered: &LoweredModule,
        declarations: &Declarations,
        aggregates: &'a AggregateCatalog,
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
                });
        }
        Ok(())
    }

    pub(crate) fn diagnose(
        &mut self,
        visible: &AggregateCatalog,
        source_span: impl Fn(Span) -> Option<FileSpan>,
        diagnostics: &mut DiagnosticBuffer,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        cancel.check()?;
        for candidates in self.traits.values_mut() {
            candidates.diagnose(visible, &source_span, diagnostics, cancel)?;
        }
        Ok(())
    }
}

impl TraitCandidates<'_> {
    fn diagnose(
        &mut self,
        visible: &AggregateCatalog,
        source_span: &impl Fn(Span) -> Option<FileSpan>,
        diagnostics: &mut DiagnosticBuffer,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        let mut reachable = Vec::new();
        for (&provider, candidates) in &self.providers {
            cancel.check()?;
            if !visible.includes_module(provider) {
                continue;
            }
            // Same-module pairs are checked before the catalog admits the headers.
            for &(earlier, previous) in &reachable {
                cancel.check()?;
                let overlaps = match self.pairs.entry([earlier, provider]) {
                    Entry::Occupied(entry) => entry.into_mut(),
                    Entry::Vacant(entry) => entry.insert(compare(previous, candidates, cancel)?),
                };
                for &[left, right] in overlaps.iter() {
                    cancel.check()?;
                    diagnostics.push(overlap_diagnostic(
                        &previous[left],
                        &candidates[right],
                        source_span,
                    ));
                }
            }
            reachable.push((provider, candidates.as_slice()));
        }
        Ok(())
    }
}

fn compare(
    previous: &[Candidate<'_>],
    current: &[Candidate<'_>],
    cancel: &CancellationToken,
) -> Result<Vec<[usize; 2]>, Cancelled> {
    let mut overlaps = Vec::new();
    for (right, second) in current.iter().enumerate() {
        for (left, first) in previous.iter().enumerate() {
            cancel.check()?;
            let a = first.implementation;
            let b = second.implementation;
            if impl_headers_overlap(
                &a.for_type,
                &a.trait_type.arguments,
                &b.for_type,
                &b.trait_type.arguments,
            ) {
                overlaps.push([left, right]);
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
