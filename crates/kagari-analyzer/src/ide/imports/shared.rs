//! Request-local intersection of written module routes, before choosing aliases.

use crate::AnalyzerQueries;
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::ModuleIdentity,
};
use kagari_hir::imports::{
    NamespaceId, ResolvedTarget,
    catalog::{LookupContext, LookupResult},
};
use kagari_sema::{
    aggregates::CatalogView,
    analysis::error::AnalysisError,
    db::{ModuleView, ProjectView},
};
use kagari_source::identity::FileId;
use kagari_types::names::NameNamespace;
use std::{
    collections::{HashMap, HashSet, VecDeque, hash_map::Entry},
    iter,
};

pub(in crate::ide) type Prefixes = HashMap<ModuleIdentity, Vec<String>>;

type Scopes = HashMap<(Vec<FileId>, bool), Vec<Prefixes>>;

/// One request, with a separate search for each tuple of importing modules.
/// A code action range may span several inline modules.
pub struct SharedRoutes<'a> {
    views: Vec<&'a ProjectView>,
    scopes: Scopes,
}

/// The local projection of a joint search, in request order.
pub struct Owner<'a> {
    views: &'a [&'a ProjectView],
    scopes: &'a mut Scopes,
    index: usize,
}

impl<'a> SharedRoutes<'a> {
    pub fn new(views: impl IntoIterator<Item = &'a ProjectView>) -> Self {
        Self {
            views: views.into_iter().collect(),
            scopes: HashMap::new(),
        }
    }

    /// Project onto the view at `index` in the original request order.
    /// Single-owner searches use the existing target-directed lookup.
    pub fn owner(&mut self, index: usize) -> Option<Owner<'_>> {
        (self.views.len() > 1).then_some(Owner {
            views: &self.views,
            scopes: &mut self.scopes,
            index,
        })
    }
}

impl<'a> Owner<'a> {
    pub(in crate::ide) fn prefixes(
        self,
        file: FileId,
        offset: usize,
        methods: bool,
        cancel: &CancellationToken,
    ) -> Result<&'a Prefixes, Cancelled> {
        let mut modules = Vec::with_capacity(self.views.len());
        for view in self.views {
            cancel.check()?;
            if let Some(module) = view.queries().analysis_at(file, offset) {
                modules.push(module);
            }
        }
        let key = (modules.iter().map(|m| m.source().id()).collect(), methods);
        let paths = match self.scopes.entry(key) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let paths = if modules.len() == self.views.len() {
                    intersect(self.views[0], &modules, methods, cancel)?
                } else {
                    vec![Prefixes::new(); self.views.len()]
                };
                entry.insert(paths)
            }
        };
        Ok(&paths[self.index])
    }
}

// A root determines package participation and can be shadowed in an expression.
// Within one root, equal namespace tuples have exactly the same continuations.
// BFS keeps one shortest witness per tuple, even for cycles and alias diamonds.
fn intersect(
    first: &ProjectView,
    modules: &[ModuleView<'_>],
    methods: bool,
    cancel: &CancellationToken,
) -> Result<Vec<Prefixes>, Cancelled> {
    let mut paths = vec![Prefixes::new(); modules.len()];
    let mut catalogs = Vec::new();
    if methods {
        for module in modules {
            match module.aggregates(cancel) {
                Ok(catalog) => catalogs.push(catalog),
                Err(AnalysisError::Cancelled) => return Err(Cancelled),
                // A missing implementation scope cannot authorize any method import.
                Err(_) => return Ok(paths),
            }
        }
    }
    let active = catalogs
        .iter()
        .map(|c| c.scope(cancel))
        .collect::<Result<Vec<_>, _>>()?;
    let aliases = first
        .physical_sources()
        .packages()
        .scope(modules[0].identity().package())
        .into_iter()
        .flat_map(|s| s.dependency_aliases.iter().map(|(name, _)| name.as_str()));
    for root in iter::once("crate").chain(aliases) {
        cancel.check()?;
        let Some(start) = step(modules, &active, None, root, cancel)? else {
            continue;
        };
        let mut seen = HashSet::from([start.clone()]);
        let mut pending = VecDeque::from([(start, root.to_owned())]);

        while let Some((state, prefix)) = pending.pop_front() {
            cancel.check()?;
            for ((module, ns), index) in modules.iter().zip(&state).zip(paths.iter_mut()) {
                if let NamespaceId::Module(unit) = ns
                    && let Some(id) = module.names().catalog.module_for_unit(unit)
                {
                    index.entry(id.clone()).or_default().push(prefix.clone());
                }
            }
            let Some((_, scope)) = modules[0].names().catalog.namespace_scope(&state[0]) else {
                continue;
            };
            // Only written bindings, not implicit dependency shortcuts in the
            // reader's own local scope. Check access with the original importer.
            for name in scope.spellings() {
                cancel.check()?;
                if scope
                    .entry(name, NameNamespace::Type)
                    .is_none_or(|entry| entry.strong.is_empty() && entry.globs.is_empty())
                {
                    continue;
                }
                if let Some(child) = step(modules, &active, Some(&state), name, cancel)?
                    && seen.insert(child.clone())
                {
                    pending.push_back((child, format!("{prefix}::{name}")));
                }
            }
        }
    }
    Ok(paths)
}

fn step(
    modules: &[ModuleView<'_>],
    active: &[CatalogView<'_>],
    state: Option<&[NamespaceId]>,
    name: &str,
    cancel: &CancellationToken,
) -> Result<Option<Vec<NamespaceId>>, Cancelled> {
    let mut next = Vec::with_capacity(modules.len());
    for (i, module) in modules.iter().enumerate() {
        let names = module.names();
        let Some(unit) = names.items.source_unit() else {
            return Ok(None);
        };
        let ctx = LookupContext::new(unit);
        let hit = match state {
            None => names
                .catalog
                .absolute(&ctx, &[name], NameNamespace::Type, cancel)?,
            Some(state) => {
                names
                    .catalog
                    .lookup_member(&ctx, &state[i], name, NameNamespace::Type, cancel)?
            }
        };
        let LookupResult::Found(hit) = hit else {
            return Ok(None);
        };
        let ResolvedTarget::Namespace(
            ns @ (NamespaceId::Module(_) | NamespaceId::InstalledPrefix(_)),
        ) = hit.target
        else {
            return Ok(None);
        };
        // A method import must not activate an unchecked implementation set.
        if let Some(scope) = active.get(i)
            && let NamespaceId::Module(unit) = ns
            && !names
                .catalog
                .module_for_unit(&unit)
                .is_some_and(|id| scope.includes_module(id))
        {
            return Ok(None);
        }
        next.push(ns);
    }
    Ok(Some(next))
}
