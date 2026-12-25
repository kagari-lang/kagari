//! Candidate spellings for one request. The catalog still validates each path.

use super::{definition, module_prefixes};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_hir::imports::{
    NamespaceId, ResolvedTarget,
    catalog::{LookupContext, LookupResult},
};
use kagari_sema::{
    aggregates::CatalogView,
    db::{ModuleView, ProjectView},
};
use kagari_types::names::NameNamespace;
use std::collections::{HashMap, HashSet, VecDeque};

type Alias<'a> = (&'a ModuleIdentity, &'a str);

/// Kept for one importer and one search (names or receiver methods).
/// A private module can export many declarations through one public facade.
/// Read that facade's type bindings only once, on the first failed direct path.
#[derive(Default)]
pub(super) struct Reexports<'a> {
    prefixes: HashMap<ModuleIdentity, Vec<String>>,
    owners: HashSet<ModuleIdentity>,
    readers: HashSet<&'a ModuleIdentity>,
    traits: HashMap<&'a DefinitionId, Vec<Alias<'a>>>,
    modules: HashMap<&'a ModuleIdentity, Vec<Alias<'a>>>,
}

impl<'a> Reexports<'a> {
    pub(super) fn trait_aliases(
        &mut self,
        view: &'a ProjectView,
        target: &DefinitionId,
        active: &CatalogView<'_>,
        cancel: &CancellationToken,
    ) -> Result<Vec<Alias<'a>>, Cancelled> {
        self.collect(view, target.module(), Some(active), cancel)?;
        Ok(self.traits.get(target).cloned().unwrap_or_default())
    }

    pub(super) fn method_prefixes(
        &mut self,
        view: &'a ProjectView,
        importer: ModuleView<'_>,
        target: &ModuleIdentity,
        active: &CatalogView<'_>,
        cancel: &CancellationToken,
    ) -> Result<&[String], Cancelled> {
        if !self.prefixes.contains_key(target) {
            let paths = self.find_paths(view, importer, target, Some(active), cancel)?;
            self.prefixes.insert(target.clone(), paths);
        }
        Ok(&self.prefixes[target])
    }

    pub(super) fn find_paths(
        &mut self,
        view: &'a ProjectView,
        importer: ModuleView<'_>,
        target: &ModuleIdentity,
        active: Option<&CatalogView<'_>>,
        cancel: &CancellationToken,
    ) -> Result<Vec<String>, Cancelled> {
        let names = importer.names();
        let Some(unit) = names.items.source_unit() else {
            return Ok(Vec::new());
        };
        let ctx = LookupContext::new(unit);
        let reaches = |hit: LookupResult, owner: &ModuleIdentity| {
            matches!(hit, LookupResult::Found(hit)
                if matches!(hit.target, ResolvedTarget::Namespace(ns)
                    if names.catalog.module_for_namespace(&ns) == Some(owner)))
        };
        let mut seen = HashSet::from([target.clone()]);
        let mut pending = VecDeque::from([(target.clone(), String::new())]);
        while let Some((module, suffix)) = pending.pop_front() {
            cancel.check()?;
            let mut paths = module_prefixes(view, importer.identity(), &module);
            for path in &paths {
                let parts: Vec<_> = path.split("::").collect();
                if module.is_root()
                    || reaches(
                        names
                            .catalog
                            .absolute(&ctx, &parts, NameNamespace::Type, cancel)?,
                        &module,
                    )
                {
                    for path in &mut paths {
                        path.push_str(&suffix);
                    }
                    return Ok(paths);
                }
            }
            // Walk backwards through visible module bindings. A public
            // parent alias can expose this module without renaming it.
            // Each edge must select this exact child, so another route to
            // the same parent cannot improve the remaining lookup.
            self.collect(view, &module, active, cancel)?;
            let parent = module.parent();
            let direct = parent.as_ref().zip(module.last_segment());
            let mut edges: Vec<_> = self
                .modules
                .get(&module)
                .into_iter()
                .flatten()
                .copied()
                .chain(direct)
                .collect();
            edges.sort_unstable();
            edges.dedup();
            for (reader, name) in edges {
                cancel.check()?;
                if seen.contains(reader) {
                    continue;
                }
                let Some(unit) = names.catalog.source_unit(reader) else {
                    continue;
                };
                let edge = names.catalog.lookup_member(
                    &ctx,
                    &NamespaceId::Module(unit),
                    name,
                    NameNamespace::Type,
                    cancel,
                )?;
                if reaches(edge, &module) {
                    seen.insert(reader.clone());
                    pending.push_back((reader.clone(), format!("::{name}{suffix}")));
                }
            }
        }
        Ok(Vec::new())
    }

    fn collect(
        &mut self,
        view: &'a ProjectView,
        target: &ModuleIdentity,
        active: Option<&CatalogView<'_>>,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        if !self.owners.insert(target.clone()) {
            return Ok(());
        }
        let graph = view.module_graph();
        for reader in graph.binding_readers(target).unwrap_or_default() {
            cancel.check()?;
            // A new facade package could bring extra implementations into
            // scope, invalidating our proof of the selected method.
            if !self.readers.insert(reader)
                || active.is_some_and(|scope| !scope.includes_module(reader))
            {
                continue;
            }
            let Some(module) = view.module_by_identity(reader) else {
                continue;
            };
            let names = module.names();
            for spelling in names.items.spellings() {
                cancel.check()?;
                let Some(entry) = names.items.entry(spelling, NameNamespace::Type) else {
                    continue;
                };
                for binding in entry.strong.iter().chain(&entry.globs) {
                    cancel.check()?;
                    let Some(resolved) = binding.resolution.target() else {
                        continue;
                    };
                    if let ResolvedTarget::Namespace(NamespaceId::Module(unit)) = resolved
                        && let Some(owner) = names.catalog.module_for_unit(unit)
                    {
                        self.modules
                            .entry(owner)
                            .or_default()
                            .push((reader, spelling));
                    } else if active.is_some()
                        && let Some(id) = definition(module, resolved)
                        && id.kind() == Some(DefinitionKind::Trait)
                    {
                        self.traits.entry(id).or_default().push((reader, spelling));
                    }
                }
            }
        }
        Ok(())
    }
}
