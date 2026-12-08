//! Follow the selected import origins back to an explicitly spelled alias.

use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    span::Span,
};
use kagari_hir::imports::{
    BindingOrigin, ImportKind, ResolvedTarget,
    catalog::{LookupContext, LookupHit, LookupResult, NamespaceResult},
};
use kagari_sema::db::ProjectView;
use kagari_source::{identity::FileSpan, source::SourceFile};
use kagari_types::names::NameNamespace;
use std::collections::HashSet;

#[derive(Clone, Copy)]
pub(super) enum AliasRoute {
    Binding(FileSpan),
    Ambiguous,
}

pub(super) fn classifies_alias(
    project: &ProjectView,
    document: &SourceFile,
    span: Span,
    hit: &LookupHit,
    cancel: &CancellationToken,
) -> Result<Option<AliasRoute>, Cancelled> {
    let Some(spelling) = document.text().get(span.start..span.end) else {
        return Ok(None);
    };
    let mut pending = hit.via.clone();
    let mut visited = HashSet::new();
    let mut found = None;
    let mut direct = false;
    while let Some(origin) = pending.pop() {
        cancel.check()?;
        let (BindingOrigin::NamedImport(id) | BindingOrigin::GlobImport(id)) = origin else {
            direct |= matches!(origin, BindingOrigin::Declaration(reference) if hit.target == ResolvedTarget::Source(reference));
            continue;
        };
        if !visited.insert(id) {
            continue;
        }
        let Some(module) = project.module(id.unit.file) else {
            continue;
        };
        let names = module.names();
        let Some(directive) = names
            .imports
            .directives
            .get(id.slot as usize)
            .filter(|directive| directive.id == id)
        else {
            continue;
        };
        let Some(leaf) = directive.span else {
            continue;
        };
        // Navigation includes the import leaf that contains the selected path.
        // In that case follow the binding of the selected component itself.
        if leaf.file == document.id()
            && leaf.range.start <= span.start
            && span.end <= leaf.range.end
        {
            continue;
        }
        let context = LookupContext::new(&id.unit).excluding(id, hit.namespace);
        let lookup = match &directive.kind {
            ImportKind::Named { alias } => {
                if !directive
                    .resolution
                    .targets()
                    .any(|target| *target == hit.target)
                {
                    continue;
                }
                if let Some(alias) = alias {
                    if alias.as_str() == spelling {
                        if found.is_some_and(|previous| previous != leaf) {
                            return Ok(Some(AliasRoute::Ambiguous));
                        }
                        found = Some(leaf);
                    }
                    continue;
                }
                if directive
                    .segments
                    .last()
                    .is_none_or(|last| last != spelling)
                {
                    continue;
                }
                names
                    .catalog
                    .absolute(&context, &directive.segments, hit.namespace, cancel)?
            }
            ImportKind::Glob => {
                let Some(target) = directive.resolution.target() else {
                    continue;
                };
                let context = LookupContext::new(&id.unit).excluding(id, NameNamespace::Type);
                let NamespaceResult::Found(namespace) =
                    names.catalog.namespace_of(&context, target, cancel)?
                else {
                    continue;
                };
                names.catalog.lookup_member(
                    &context,
                    &namespace,
                    spelling,
                    hit.namespace,
                    cancel,
                )?
            }
        };
        if let LookupResult::Found(through) = lookup
            && through.target == hit.target
        {
            pending.extend(through.via);
        }
    }
    Ok(found.map(|binding| {
        if direct {
            AliasRoute::Ambiguous
        } else {
            AliasRoute::Binding(binding)
        }
    }))
}
