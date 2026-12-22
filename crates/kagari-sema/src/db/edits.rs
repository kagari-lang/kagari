//! Resident edits against an exact captured project.

use super::{ProjectView, SemanticDb, declarations::ModuleEntry, semantic_cache::WorkspaceCache};
use crate::analysis::error::AnalysisError;
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    observe,
};
use kagari_hir::hir::item::function::FunctionKind;
use kagari_source::{identity::FileId, source::SourceExtent, source_database::SourceSnapshot};
use std::sync::Arc;

impl SemanticDb {
    /// Prepare a new revision after a document replacement. The supplied
    /// snapshot is authoritative even when the previous view is stale.
    pub fn snapshot_edit(
        &mut self,
        previous: &ProjectView,
        sources: SourceSnapshot,
        file: FileId,
        cancel: &CancellationToken,
    ) -> Result<ProjectView, AnalysisError> {
        cancel.check()?;
        let inputs = previous.inputs();
        if previous.physical_sources().file(file).is_none()
            || inputs.parse_limits() != self.parse_limits
            || inputs.const_limits() != self.const_limits
            || inputs.max_semantic_diagnostics() != self.max_semantic_diagnostics
            || inputs.source_root() != self.source_root
            || !previous.0.suppliers.is_empty()
            || previous.0.session.is_some()
        {
            return self.snapshot(sources, cancel);
        }
        let prior = previous.capture_sources(cancel)?;
        let mut next =
            self.prepare_snapshot(sources, None, Some(&prior), Some(previous), cancel)?;
        let old = &previous.0;
        let new = Arc::get_mut(&mut next.0).expect("unpublished snapshot");
        let Some(facts) = old.signatures.get() else {
            return Ok(next);
        };
        let Some(key) = facts.workspace() else {
            return Ok(next);
        };
        if old.sources.packages() != new.sources.packages()
            || old.modules.len() != new.modules.len()
            || !facts.shared_valid
        {
            return Ok(next);
        }
        let mut changed = Vec::new();
        for (&id, entry) in &new.modules {
            cancel.check()?;
            let Some(before) = old.modules.get(&id) else {
                return Ok(next);
            };
            if !entry.diagnostics.is_empty()
                || before.header.declarations.implementation_ids()
                    != entry.header.declarations.implementation_ids()
                || before.header.names.facts().imports.dependencies
                    != entry.header.names.facts().imports.dependencies
            {
                return Ok(next);
            }
            if Arc::ptr_eq(&before.header.lowered, &entry.header.lowered) {
                continue;
            }
            if entry.source().origin_id() != file
                || before.source().origin_id() != file
                || !same_declarations(before, entry, cancel)?
            {
                observe::count("sema.edit_changed_inputs", 1);
                return Ok(next);
            }
            changed.push(id);
        }
        let cache = WorkspaceCache {
            cache: self.semantic_cache.clone(),
            key,
            session: None,
        };
        let Some(rebound) = facts.rebind_edit(&new.modules, &changed, cache, &new.graph, cancel)?
        else {
            return Ok(next);
        };
        new.signatures = rebound.into();
        new.root_check = previous.root_check_after_edit(changed, cancel)?;
        observe::count("sema.body_edits", 1);
        Ok(next)
    }
}

// A digest can reject a candidate cheaply. Acceptance additionally requires
// identical authored text outside a single executable block, no local
// declarations and the exact paths and implicit imports read by HIR.
fn same_declarations(
    before: &ModuleEntry,
    after: &ModuleEntry,
    cancel: &CancellationToken,
) -> Result<bool, Cancelled> {
    let left = &before.header.lowered;
    let right = &after.header.lowered;
    if before.items_digest != after.items_digest
        || before.source().module_identity() != after.source().module_identity()
        || after.has_header_errors
        || !after.diagnostics.is_empty()
        || before.source().copied_sources().next().is_some()
        || after.source().copied_sources().next().is_some()
        || !left.same_references(right, cancel)?
    {
        return Ok(false);
    }
    let a = before.source().text();
    let b = after.source().text();
    match (before.source().extent(), after.source().extent()) {
        (SourceExtent::Inline { range: x, .. }, SourceExtent::Inline { range: y, .. }) => {
            return Ok(a[x.start..x.end] == b[y.start..y.end]);
        }
        (SourceExtent::Whole, SourceExtent::Whole) => {}
        _ => return Ok(false),
    }
    for headers in [&left.module.headers, &right.module.headers] {
        if headers
            .functions
            .iter()
            .any(|f| matches!(f.kind, FunctionKind::Local { .. }))
            || headers.statics.iter().any(|s| s.owner.is_some())
        {
            return Ok(false);
        }
    }
    // Compare both unchanged regions once, even for a file with many functions.
    let (a_trim, b_trim) = (a.trim_start(), b.trim_start());
    let prefix = a_trim
        .bytes()
        .zip(b_trim.bytes())
        .take_while(|(x, y)| x == y)
        .count();
    let suffix = a
        .bytes()
        .rev()
        .zip(b.bytes().rev())
        .take_while(|(x, y)| x == y)
        .count();
    for f in &left.module.headers.functions {
        cancel.check()?;
        if f.kind != FunctionKind::User {
            continue;
        }
        let Some(g) = right.module.headers.functions.get(f.id.index()) else {
            return Ok(false);
        };
        let (Some(x), Some(y)) = (
            left.module.function_body(f.id),
            right.module.function_body(g.id),
        ) else {
            continue;
        };
        let x = left.module.block_span(x);
        let y = right.module.block_span(y);
        let start = x.start - (a.len() - a_trim.len());
        let end = a.len() - x.end;
        if start <= prefix
            && end <= suffix
            && start == y.start - (b.len() - b_trim.len())
            && end == b.len() - y.end
        {
            return Ok(true);
        }
    }
    Ok(false)
}
