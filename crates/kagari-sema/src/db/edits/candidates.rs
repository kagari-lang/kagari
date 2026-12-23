//! A change to trait membership still requires ordinary coherence checking.
//! Reuse completed body verdicts only after the new headers are valid.

use crate::{
    aggregates::candidates::CandidateReads,
    analysis::error::AnalysisError,
    db::{ProjectView, views::ProjectData},
};
use kagari_base::{cancellation::CancellationToken, observe};
use kagari_hir::{hir::item::Item, lower::LoweredModule};
use kagari_source::{identity::FileId, source::SourceExtent};

// Compare both sides of the affected item once. A token boundary before
// an insertion prevents the edit from splitting an unrelated identifier.
// Inherent members and associated items also have other consumers.
fn trait_edit(before: &LoweredModule, after: &LoweredModule) -> bool {
    fn surroundings(module: &LoweredModule, offset: usize) -> Option<(&str, &str)> {
        let text = module.source.text();
        let items = &module.module.headers.impls;
        let index =
            items.partition_point(|i| module.module.item_site(Item::Impl(i.id)).full.end < offset);
        let item = items.get(index)?;
        let span = module.module.item_site(Item::Impl(item.id)).full;
        if span.start > offset
            || item.trait_ref.is_none()
            || !item.associated_consts.is_empty()
            || !item.associated_types.is_empty()
        {
            return None;
        }
        Some((&text[..span.start], &text[span.end..]))
    }

    if !before.module.headers.attributes.is_empty() || !after.module.headers.attributes.is_empty() {
        return false;
    }
    let old = before.module.headers.impls.len();
    let new = after.module.headers.impls.len();
    if old.max(new) == 0 || old.abs_diff(new) > 1 {
        return false;
    }
    let a = before.source.text();
    let b = after.source.text();
    let offset = a.bytes().zip(b.bytes()).take_while(|(x, y)| x == y).count();
    if old == new {
        return surroundings(before, offset)
            .is_some_and(|part| surroundings(after, offset) == Some(part));
    }
    let (longer, shorter) = if old < new { (after, a) } else { (before, b) };
    let text = longer.source.text();
    let Some(rest) = text.get(offset..) else {
        return false;
    };
    let offset = text.len() - rest.trim_start().len();
    surroundings(longer, offset).is_some_and(|(left, right)| {
        // Preserve the entire prefix before any following code. In
        // particular a newline can be the terminator of a line comment.
        if right.trim().is_empty() {
            return shorter.trim_end() == left.trim_end();
        }
        (left.is_empty() || left.ends_with([';', '}']) || left.ends_with(char::is_whitespace))
            && shorter
                .strip_prefix(left)
                .is_some_and(|rest| rest.trim_start() == right.trim_start())
    })
}

pub(super) fn reuse(
    previous: &ProjectView,
    next: &mut ProjectData,
    file: FileId,
    cancel: &CancellationToken,
) -> Result<(), AnalysisError> {
    let old = &previous.0;
    let Some(before) = old.signatures.get() else {
        return Ok(());
    };
    if !before.shared_valid
        || old.has_declaration_errors
        || next.has_declaration_errors
        || old.inline_modules.contains_key(&file)
        || next.inline_modules.contains_key(&file)
        || old.modules.len() != next.modules.len()
    {
        return Ok(());
    }
    let (Some(left), Some(right)) = (old.modules.get(&file), next.modules.get(&file)) else {
        return Ok(());
    };
    let left = &left.header.lowered;
    let right = &right.header.lowered;
    if !matches!(left.source.extent(), SourceExtent::Whole)
        || !matches!(right.source.extent(), SourceExtent::Whole)
        || left.source.copied_sources().next().is_some()
        || right.source.copied_sources().next().is_some()
        || !trait_edit(left, right)
    {
        return Ok(());
    }
    let owner = left.source.module_identity();
    let (Some(prior), Some(current)) = (old.graph.node(owner), next.graph.node(owner)) else {
        return Ok(());
    };
    if prior.dependencies() != current.dependencies() {
        return Ok(());
    }
    let after = next.signature_facts(cancel)?;
    if !after.shared_valid {
        return Ok(());
    }
    let mut changes = CandidateReads::default();
    let a = before.aggregates.scope(cancel)?;
    let b = after.aggregates.scope(cancel)?;
    // Include both heads of any changed or renumbered candidate. Derived
    // facts can also change outside the edited module.
    for (source, target) in [(&a, &b), (&b, &a)] {
        for item in source.implementations() {
            cancel.check()?;
            if target.implementation_signature(&item.id) != Some(item) {
                changes.changed(item);
            }
        }
    }
    let mut dirty = vec![file];
    let mut clean = Vec::new();
    for (id, entry) in old.modules.base.iter() {
        cancel.check()?;
        if *id == file {
            continue;
        }
        let Some(current) = next.modules.get(id) else {
            return Ok(());
        };
        if old
            .graph
            .catalog
            .unit_for_lowering(&current.header.lowered)
            .is_none()
        {
            return Ok(());
        }
        let evidence = old
            .modules
            .bound
            .as_ref()
            .and_then(|b| b.projection.refreshed.get(id))
            .unwrap_or(&entry.evidence);
        if let Some(reads) = evidence.candidates.get()
            && !reads.affected(&changes, cancel)?
        {
            clean.push((*id, evidence.clone()));
        } else {
            dirty.push(*id);
        }
    }
    observe::count("sema.candidate_invalidations", dirty.len() - 1);
    observe::count("sema.candidate_reused", clean.len());
    next.root_check = previous.root_check_after_edit(dirty, cancel)?;
    for (id, evidence) in clean {
        cancel.check()?;
        next.modules
            .get_mut(&id)
            .expect("fresh declarations")
            .evidence = evidence;
    }
    Ok(())
}
