//! Lexical declarations affected by removing a constructor's recovery mask.

use crate::{file::FileQueries, scope::ScopeIndex};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_hir::imports::ResolvedTarget;
use kagari_sema::{declarations::DeclarationId, resolver::resolved::ResolvedName};
use kagari_types::names::NameNamespace;

pub(super) fn removing_local(
    file: &FileQueries<'_>,
    name: &str,
    cancel: &CancellationToken,
    renamed: &DeclarationId,
) -> Result<bool, Cancelled> {
    let facts = file.facts();
    if !facts
        .names
        .items
        .lookup(name, NameNamespace::Value)
        .and_then(|hit| hit.target())
        .as_ref()
        .is_some_and(ResolvedTarget::is_pattern_constructor)
    {
        return Ok(false);
    }
    // Resolve the declaration's scope once, not one scope per same-named leaf.
    let Some(target) = facts.declarations.get(renamed) else {
        return Ok(true);
    };
    let extent = ScopeIndex::unshadowed_extent(
        facts.lowered,
        facts.names,
        facts.declarations,
        target,
        cancel,
    );
    cancel.check()?;
    let Some(extent) = extent else {
        return Ok(false);
    };
    let affected =
        |start| start != target.origin.range.start && (extent.start..extent.end).contains(&start);
    // The first other declaration in this region would either stop binding
    // or inherit the constructor conflict. Include noncanonical alternatives.
    let nodes = &facts.lowered.module.nodes;
    for (id, local) in nodes.locals() {
        cancel.check()?;
        if local.name == name && affected(nodes.local_span(id).start) {
            return Ok(true);
        }
    }
    for binding in facts.names.bindings() {
        cancel.check()?;
        if binding.name == name
            && !matches!(binding.resolved, ResolvedName::Local(_))
            && let Some(decl) = facts.declarations.target(binding.resolved.clone())
            && affected(decl.origin.range.start)
        {
            return Ok(true);
        }
    }
    Ok(false)
}
