//! Candidate spellings for one request. The catalog still validates each path.

use super::{definition, module_prefixes, shared::Prefixes};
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
    pub(super) shared: Option<&'a Prefixes>,
    prefixes: Prefixes,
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
        if let Some(paths) = self.shared {
            return Ok(paths.get(target).map_or(&[], Vec::as_slice));
        }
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
        if let Some(paths) = self.shared {
            return Ok(paths.get(target).cloned().unwrap_or_default());
        }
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
        let mut found = Vec::new();
        let mut roots = Vec::new();
        let mut suffixes = HashMap::from([(target.clone(), String::new())]);
        let mut next = HashMap::new();
        let mut alternatives = HashMap::<_, Vec<String>>::new();
        let mut pending = VecDeque::from([target.clone()]);
        while let Some(module) = pending.pop_front() {
            cancel.check()?;
            let paths = module_prefixes(view, importer.identity(), &module);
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
                    roots.push((module.clone(), path.clone()));
                }
            }
            // Walk backwards through visible module bindings. A public
            // parent alias can expose this module without renaming it.
            // Keep distinct aliases to the same child. Expand each module only
            // once so cycles cannot manufacture unbounded routes.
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
                    let suffix = format!("::{name}{}", suffixes[&module]);
                    if !suffixes.contains_key(reader) {
                        suffixes.insert(reader.clone(), suffix);
                        next.insert(reader.clone(), module.clone());
                        pending.push_back(reader.clone());
                    } else if reader != target {
                        alternatives.entry(reader.clone()).or_default().push(suffix);
                    }
                }
            }
        }
        // Replay each alternate edge through the reachable prefix of its
        // reader. The physical path to that reader may be private. Walk only
        // the BFS tree, never the Cartesian product of sibling aliases.
        for (root, prefix) in roots {
            cancel.check()?;
            let path = format!("{prefix}{}", suffixes[&root]);
            let mut reader = &root;
            while let Some(child) = next.get(reader) {
                cancel.check()?;
                if let Some(routes) = alternatives.get(reader) {
                    let prefix = &path[..path.len() - suffixes[reader].len()];
                    for suffix in routes {
                        cancel.check()?;
                        found.push(format!("{prefix}{suffix}"));
                    }
                }
                reader = child;
            }
            found.push(path);
        }
        found.sort_unstable();
        found.dedup();
        Ok(found)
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
                    if self.shared.is_none()
                        && let ResolvedTarget::Namespace(NamespaceId::Module(unit)) = resolved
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
