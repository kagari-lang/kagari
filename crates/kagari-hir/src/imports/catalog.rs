//! Snapshot-owned, unfiltered namespaces. Targets never carry member tables.
mod bundled;
pub(crate) mod definitions;

use crate::{
    collections::{HashMap, HashSet},
    imports::{
        BindingCandidate, BindingOrigin, DirectiveId, LocalName, NamespaceId, ResolvedTarget,
        SourceDeclRef, SourceUnit,
        bindings::LookupOutcome,
        builder::candidate,
        catalog::bundled::BundledImports,
        environment::{ImportEnvironment, package_targets},
        solver::{Observation, PendingGlobs},
    },
    resolver::table::NameTable,
};
use kagari_common::{
    cancellation::{CancellationToken, Cancelled},
    identity::{
        ModuleIdentity, PackageId,
        map::DefinitionContext,
        table::{DefinitionTable, module::ModuleHandle},
    },
};
use kagari_source::package::PackageEnvironment;
use kagari_types::{declaration::names::NameNamespace, visibility::Visibility};
use smallvec::SmallVec;
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Unfiltered member candidates for one namespace and its glob-expansion policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamespaceTable {
    /// Logical owner used when constructing/accessing this namespace.
    pub owner: ModuleHandle,
    /// Shared tiered candidates; visibility is checked against a lookup context.
    pub names: Arc<NameTable>,
    /// Whether this namespace permits `use ...::*` expansion.
    pub glob_allowed: bool,
}

/// Canonical namespace lookup data retained by one module graph/snapshot.
///
/// ```text
/// scope.hit("m") -> Found(namespace target)
/// namespace_of(target) -> NamespaceId
/// lookup_member(ctx, namespace, "nested") -> Found(next target)
/// namespace_of(next target) -> next NamespaceId
/// lookup_member(ctx, next namespace, "value") -> canonical declaration
/// ```
///
/// [`Self::resolve_path`] performs this walk and accumulates binding origins.
/// Tables retain private candidates as well as public ones: lookup checks access
/// at each component. Source references must still belong to this catalog. A target
/// stores only identity, so aliases do not copy member tables.
#[derive(Debug, Clone)]
pub struct NamespaceCatalog {
    /// Immutable identity prefix owning every module handle in this catalog.
    pub(crate) definitions: DefinitionTable,
    /// All exact source units grouped by logical module identity; multiple entries remain ambiguous.
    pub(crate) modules: BTreeMap<ModuleHandle, Vec<SourceUnit>>,
    /// Namespace identity to owner, shared name table and glob policy.
    pub(crate) namespaces: HashMap<NamespaceId, NamespaceTable>,
    /// One package projection, shared with the solver's draft catalog.
    packages: Arc<PackageEnvironment>,
    /// Shared language inputs for authored sources, populated only on the ordinary route.
    bundled: Arc<BundledImports>,
    /// Compatibility inputs for structured declarations and offline publication.
    pub(crate) environment: Arc<ImportEnvironment>,
    pub(super) module_dependencies: BTreeMap<ModuleHandle, BTreeSet<ModuleHandle>>,
}

/// A canonical target plus the selected binding origins along its lookup path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LookupHit {
    pub(crate) support: HashSet<(DirectiveId, NameNamespace)>,
    /// Category selected at this source site.
    pub namespace: NameNamespace,
    /// Destination identity, independent of the import spelling.
    pub target: ResolvedTarget,
    /// Origins retained in traversal order, including equal-target glob contributions.
    pub via: Vec<BindingOrigin>,
}

/// Detailed lookup outcome, preserving failure distinctions for diagnostics and tooling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LookupResult {
    /// One target with its selected provenance.
    Found(LookupHit),
    /// No binding with that spelling exists.
    Missing,
    /// A binding exists but has no resolved target; weaker tiers stay hidden.
    Unresolved,
    /// Selected candidates conflict; the list may be empty for a package/module collision.
    Ambiguous(Vec<BindingCandidate>),
    /// Candidates exist but are not accessible from the importer.
    Inaccessible(Vec<BindingCandidate>),
    /// The selected target cannot be entered as a member container.
    NotNamespace,
    /// A source unit does not belong to the retained catalog.
    StaleSource,
}

impl LookupResult {
    /// Extracts a unique hit, discarding all failure distinctions.
    pub(crate) fn hit(self) -> Option<LookupHit> {
        if let Self::Found(hit) = self {
            Some(hit)
        } else {
            None
        }
    }
}

/// Whether a target can be entered for further member lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NamespaceResult {
    /// Namespace identity to use for the next component.
    Found(NamespaceId),
    /// No member namespace exists for this target.
    NotNamespace,
    /// The source target no longer belongs to this catalog.
    StaleSource,
}

#[derive(Clone, Copy)]
struct DraftLookup<'a> {
    observations: &'a RefCell<HashSet<Observation>>,
    pending_globs: &'a PendingGlobs,
}

/// Importer-relative access context supplied without mutating catalog tables.
#[derive(Clone, Copy)]
pub struct LookupContext<'a> {
    /// Logical module requesting access.
    pub importer: &'a ModuleHandle,
    avoid: Option<(DirectiveId, NameNamespace)>,
    draft: Option<DraftLookup<'a>>,
}

impl<'a> LookupContext<'a> {
    pub fn new(importer: &'a ModuleHandle) -> Self {
        Self {
            importer,
            draft: None,
            avoid: None,
        }
    }

    pub(super) fn draft(
        importer: &'a ModuleHandle,
        observations: &'a RefCell<HashSet<Observation>>,
        pending_globs: &'a PendingGlobs,
    ) -> Self {
        Self {
            draft: Some(DraftLookup {
                observations,
                pending_globs,
            }),
            ..Self::new(importer)
        }
    }

    /// Excludes one directive/category's derivations, as during semantic import selection.
    pub fn excluding(mut self, directive: DirectiveId, namespace: NameNamespace) -> Self {
        self.avoid = Some((directive, namespace));
        self
    }

    pub(super) fn observe(&self, observation: Observation) {
        if let Some(draft) = &self.draft {
            draft.observations.borrow_mut().insert(observation);
        }
    }

    pub(super) fn pending_globs(&self, namespace: &NamespaceId) -> &[BindingCandidate] {
        self.draft
            .and_then(|draft| draft.pending_globs.get(namespace))
            .map_or(&[], Arc::as_ref)
    }
}

impl NamespaceCatalog {
    /// Borrow the immutable table that owns this catalog's module handles.
    /// The table cannot be replaced independently of its namespace records.
    pub fn definitions(&self) -> &DefinitionTable {
        &self.definitions
    }

    pub(super) fn new(
        definitions: DefinitionTable,
        modules: BTreeMap<ModuleHandle, Vec<SourceUnit>>,
        packages: &PackageEnvironment,
    ) -> Self {
        Self {
            definitions,
            modules,
            namespaces: HashMap::default(),
            packages: Arc::new(packages.clone()),
            bundled: Arc::default(),
            environment: Arc::default(),
            module_dependencies: BTreeMap::new(),
        }
    }

    /// Borrow an identity already admitted into this catalog's scope.
    pub(crate) fn identity(&self, module: ModuleHandle) -> &ModuleIdentity {
        self.definitions
            .module_identity(module)
            .expect("catalog module scope")
    }

    pub(crate) fn allows(
        &self,
        visibility: Visibility,
        owner: ModuleHandle,
        accessor: ModuleHandle,
    ) -> bool {
        let (Ok(owner), Ok(accessor)) = (
            self.definitions.module_identity(owner),
            self.definitions.module_identity(accessor),
        ) else {
            return false;
        };
        visibility.allows(owner, accessor)
    }

    pub(crate) fn valid(&self, unit: &SourceUnit) -> bool {
        self.modules
            .get(&unit.module)
            .is_some_and(|units| units.contains(unit))
    }

    /// Selects one member, checking source validity, precedence and importer visibility.
    ///
    /// Lookup failures are returned as
    /// [`LookupResult`] variants, not as cancellation errors.
    ///
    /// # Errors
    ///
    /// Returns `Cancelled` when the cancellation token is set.
    pub fn lookup_member(
        &self,
        ctx: &LookupContext<'_>,
        ns: &NamespaceId,
        name: &str,
        namespace: NameNamespace,
        cancel: &CancellationToken,
    ) -> Result<LookupResult, Cancelled> {
        cancel.check()?;
        if self.definitions.module_identity(*ctx.importer).is_err() {
            return Ok(LookupResult::StaleSource);
        }
        if let NamespaceId::InstalledPrefix(module) = ns
            && self.definitions.module_identity(*module).is_err()
        {
            return Ok(LookupResult::StaleSource);
        }
        ctx.observe(Observation::Namespace(*ns));
        if let NamespaceId::Module(unit) = ns
            && !self.valid(unit)
        {
            return Ok(LookupResult::StaleSource);
        }
        if let NamespaceId::Associated(source) = ns
            && !self.valid(&source.unit)
        {
            return Ok(LookupResult::StaleSource);
        }
        let Some(table) = self.namespaces.get(ns) else {
            return Ok(LookupResult::NotNamespace);
        };
        let aliases = match ns {
            NamespaceId::Module(_) => self.implicit_alias_tier(&table.names, name, namespace),
            _ => None,
        };
        let selected = aliases
            .as_deref()
            .map(|candidates| (candidates, false))
            .or_else(|| table.names.candidates(name, namespace));
        if selected.is_none_or(|(_, strong)| !strong)
            && ctx
                .pending_globs(ns)
                .iter()
                .any(|candidate| self.allows(candidate.visibility, candidate.owner, *ctx.importer))
        {
            return Ok(LookupResult::Unresolved);
        }
        let Some((candidates, strong)) = selected else {
            return Ok(LookupResult::Missing);
        };
        if strong
            && candidates.len() > 1
            && candidates
                .iter()
                .any(|candidate| candidate.resolution == LookupOutcome::Pending)
        {
            return Ok(LookupResult::Unresolved);
        }
        if strong && candidates.len() > 1 {
            return Ok(LookupResult::Ambiguous(candidates.to_vec()));
        }
        let admitted = candidates
            .iter()
            .filter(|c| self.allows(c.visibility, c.owner, *ctx.importer))
            .cloned()
            .collect::<Vec<_>>();
        if admitted.is_empty() {
            return Ok(LookupResult::Inaccessible(candidates.to_vec()));
        }
        let acyclic = admitted
            .iter()
            .filter(|candidate| {
                ctx.avoid
                    .as_ref()
                    .is_none_or(|key| !candidate.support.contains(key))
            })
            .cloned()
            .collect::<Vec<_>>();
        if acyclic.is_empty() {
            return Ok(LookupResult::Unresolved);
        }
        Ok(NameTable::select(&acyclic, strong))
    }

    /// Obtains a target's member-container identity, checking qualified source units.
    ///
    /// This does not itself select or authorize any member; [`Self::lookup_member`]
    /// performs member access checks.
    ///
    /// # Errors
    ///
    /// Returns `Cancelled` if cancellation is observed.
    pub fn namespace_of(
        &self,
        ctx: &LookupContext<'_>,
        target: &ResolvedTarget,
        cancel: &CancellationToken,
    ) -> Result<NamespaceResult, Cancelled> {
        cancel.check()?;
        if self.definitions.module_identity(*ctx.importer).is_err() {
            return Ok(NamespaceResult::StaleSource);
        }
        Ok(match target {
            ResolvedTarget::Namespace(ns) => match ns {
                NamespaceId::InstalledPrefix(module)
                    if self.definitions.module_identity(*module).is_err() =>
                {
                    NamespaceResult::StaleSource
                }
                NamespaceId::Module(unit) if !self.valid(unit) => NamespaceResult::StaleSource,
                NamespaceId::Associated(source) if !self.valid(&source.unit) => {
                    NamespaceResult::StaleSource
                }
                _ => NamespaceResult::Found(*ns),
            },
            ResolvedTarget::Source(source) if !self.valid(&source.unit) => {
                NamespaceResult::StaleSource
            }
            ResolvedTarget::Source(source) => {
                let ns = NamespaceId::Associated(*source);
                if self.namespaces.contains_key(&ns) {
                    NamespaceResult::Found(ns)
                } else {
                    NamespaceResult::NotNamespace
                }
            }
        })
    }

    /// Walks borrowed suffix components from an existing root lookup.
    ///
    /// Empty components are skipped. A failed root/component stops traversal unchanged;
    /// successful steps append provenance. No local bindings or import records are added.
    ///
    /// # Errors
    ///
    /// Returns `Cancelled` if cancellation is observed during traversal.
    pub fn resolve_path(
        &self,
        ctx: &LookupContext<'_>,
        mut root: LookupResult,
        suffix: &[String],
        namespace: NameNamespace,
        cancel: &CancellationToken,
    ) -> Result<LookupResult, Cancelled> {
        let mut components = suffix.iter().filter(|c| !c.is_empty()).peekable();
        while let Some(component) = components.next() {
            let category = if components.peek().is_some() {
                NameNamespace::Type
            } else {
                namespace
            };
            cancel.check()?;
            let LookupResult::Found(previous) = root else {
                return Ok(root);
            };
            let ns = match self.namespace_of(ctx, &previous.target, cancel)? {
                NamespaceResult::Found(ns) => ns,
                NamespaceResult::NotNamespace => return Ok(LookupResult::NotNamespace),
                NamespaceResult::StaleSource => return Ok(LookupResult::StaleSource),
            };
            root = self.lookup_member(ctx, &ns, component, category, cancel)?;
            if let LookupResult::Found(hit) = &mut root {
                let mut via = previous.via;
                via.append(&mut hit.via);
                hit.via = via;
                hit.support.extend(previous.support);
            }
        }
        Ok(root)
    }

    /// Resolves a written absolute/relative import path using importer access rules.
    /// The context can exclude the directive being resolved to prevent self-support.
    /// Returns `Cancelled` without publishing partial lookup state.
    pub fn absolute(
        &self,
        ctx: &LookupContext<'_>,
        path: &[String],
        namespace: NameNamespace,
        cancel: &CancellationToken,
    ) -> Result<LookupResult, Cancelled> {
        cancel.check()?;
        ctx.observe(Observation::InputUniverse);
        let Some((packages, components)) = self.package_path(ctx.importer, path) else {
            return Ok(LookupResult::Missing);
        };
        if packages.len() > 1 {
            return Ok(LookupResult::Ambiguous(vec![]));
        }
        let Some(package) = packages.first() else {
            return Ok(LookupResult::Missing);
        };
        for end in 0..=components.len() {
            let Some(identity) = self
                .definitions
                .lookup_module_path(package, &components[..end])
            else {
                continue;
            };
            if let Some(units) = self.modules.get(&identity) {
                if end == components.len() && namespace == NameNamespace::Value {
                    return Ok(LookupResult::Missing);
                }
                if units.len() != 1 {
                    return Ok(LookupResult::Ambiguous(vec![]));
                }
                if !self.module_accessible(ctx, &identity, cancel)? {
                    return Ok(LookupResult::Inaccessible(vec![]));
                }
                let root = LookupResult::Found(LookupHit {
                    support: HashSet::default(),
                    namespace: NameNamespace::Type,
                    target: ResolvedTarget::Namespace(NamespaceId::Module(units[0])),
                    via: vec![],
                });
                let result = self.resolve_path(ctx, root, &components[end..], namespace, cancel)?;
                let terminal = self.definitions.lookup_module_path(package, &components);
                let physical_collision = namespace == NameNamespace::Type && terminal.and_then(|id| self.modules.get(&id)).is_some_and(|units| {
                    matches!(&result, LookupResult::Found(hit) if !matches!(&hit.target, ResolvedTarget::Namespace(NamespaceId::Module(unit)) if units.as_slice() == [*unit]))
                });
                return Ok(if physical_collision {
                    LookupResult::Ambiguous(vec![])
                } else {
                    result
                });
            }
        }
        let Some(root) = self.definitions.lookup_module_path(package, &[]) else {
            return Ok(LookupResult::Missing);
        };
        let prefix = NamespaceId::InstalledPrefix(root);
        if self.namespaces.contains_key(&prefix) {
            if components.is_empty() && namespace == NameNamespace::Value {
                return Ok(LookupResult::Missing);
            }
            return self.resolve_path(
                ctx,
                LookupResult::Found(LookupHit {
                    support: HashSet::default(),
                    namespace: NameNamespace::Type,
                    target: ResolvedTarget::Namespace(prefix),
                    via: vec![],
                }),
                &components,
                namespace,
                cancel,
            );
        }
        Ok(LookupResult::Missing)
    }

    pub(super) fn module_accessible(
        &self,
        ctx: &LookupContext<'_>,
        identity: &ModuleHandle,
        cancel: &CancellationToken,
    ) -> Result<bool, Cancelled> {
        let mut current = *identity;
        while let Some(parent) = self
            .definitions
            .module_parent(current)
            .expect("catalog root")
        {
            cancel.check()?;
            let name = self.identity(current).path.last().expect("child");
            current = parent;
            if let Some(units) = self.modules.get(&parent) {
                for unit in units {
                    if matches!(
                        self.lookup_member(
                            ctx,
                            &NamespaceId::Module(*unit),
                            name,
                            NameNamespace::Type,
                            cancel
                        )?,
                        LookupResult::Inaccessible(_)
                    ) {
                        return Ok(false);
                    }
                }
            }
        }
        Ok(true)
    }

    /// Collects foreign declarations reachable through scope bindings and accessible namespaces, guarding namespace cycles.
    pub(crate) fn reachable_sources(
        &self,
        names: &NameTable,
        cancel: &CancellationToken,
    ) -> Result<HashSet<SourceDeclRef>, Cancelled> {
        let Some(unit) = names.unit.as_ref() else {
            return Ok(HashSet::default());
        };
        let ctx = LookupContext::new(&unit.module);
        let mut pending = self
            .namespace_names(&NamespaceId::Module(*unit), names)
            .flat_map(|name| {
                NameNamespace::ALL.into_iter().filter_map(move |namespace| {
                    self.scope_hit(names, name, namespace)
                        .hit()
                        .map(|hit| hit.target)
                })
            })
            .collect::<Vec<_>>();
        let mut seen = HashSet::default();
        let mut sources = HashSet::default();
        self.add_package_namespaces(&ctx, &mut pending, cancel)?;
        while let Some(target) = pending.pop() {
            cancel.check()?;
            if let ResolvedTarget::Source(source) = &target
                && source.unit != *unit
            {
                sources.insert(*source);
            }
            let NamespaceResult::Found(ns) = self.namespace_of(&ctx, &target, cancel)? else {
                continue;
            };
            if !seen.insert(ns) {
                continue;
            }
            if let Some(table) = self.namespaces.get(&ns) {
                for name in self.namespace_names(&ns, &table.names) {
                    for namespace in NameNamespace::ALL {
                        if let Some(hit) = self
                            .lookup_member(&ctx, &ns, name, namespace, cancel)?
                            .hit()
                        {
                            pending.push(hit.target);
                        }
                    }
                }
            }
        }
        Ok(sources)
    }

    /// Resolves a scope root and suffix, falling back to an absolute path only when the root is missing; returns only unique hits.
    pub fn resolve_name(
        &self,
        names: &NameTable,
        name: &str,
        namespace: NameNamespace,
        cancel: &CancellationToken,
    ) -> Option<LookupHit> {
        self.lookup_name(names, name, namespace, cancel).ok()?.hit()
    }

    pub(crate) fn lookup_name(
        &self,
        names: &NameTable,
        name: &str,
        namespace: NameNamespace,
        cancel: &CancellationToken,
    ) -> Result<LookupResult, Cancelled> {
        let Some(unit) = &names.unit else {
            return Ok(LookupResult::Missing);
        };
        let ctx = LookupContext::new(&unit.module);
        let (root, suffix) = name.split_once("::").unwrap_or((name, ""));
        // Root lookup stays literal; its category uses raw suffix emptiness even
        // when parsing below discards every suffix component.
        let result = self.scope_hit(
            names,
            root,
            if suffix.is_empty() {
                namespace
            } else {
                NameNamespace::Type
            },
        );
        if matches!(result, LookupResult::Missing) {
            let path = name
                .split("::")
                .filter(|component| !component.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>();
            self.absolute(&ctx, &path, namespace, cancel)
        } else {
            let suffix = suffix
                .split("::")
                .filter(|component| !component.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>();
            self.resolve_path(&ctx, result, &suffix, namespace, cancel)
        }
    }
}

impl NamespaceCatalog {
    /// Qualified paths need signature projections even without a `use` binding.
    fn add_package_namespaces(
        &self,
        ctx: &LookupContext<'_>,
        pending: &mut Vec<ResolvedTarget>,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        let importer = self.identity(*ctx.importer);
        let dependency_aliases = self.package_aliases(*ctx.importer);
        for (identity, units) in &self.modules {
            cancel.check()?;
            let portable = self.identity(*identity);
            let own = portable.package == importer.package;
            let direct = dependency_aliases
                .clone()
                .any(|(_, package)| package == &portable.package);
            let explicit = self.dependency_exposure_root(ctx.importer, identity);
            if (own || explicit || (direct && portable.path.is_empty()))
                && units.len() == 1
                && self.module_accessible(ctx, identity, cancel)?
            {
                pending.push(ResolvedTarget::Namespace(NamespaceId::Module(units[0])));
            }
        }
        Ok(())
    }
}

impl NamespaceCatalog {
    fn package_path(
        &self,
        importer: &ModuleHandle,
        path: &[String],
    ) -> Option<(BTreeSet<PackageId>, Vec<String>)> {
        let importer_identity = self.identity(*importer);
        let mut segments = path
            .iter()
            .map(String::as_str)
            .filter(|segment| !segment.is_empty())
            .peekable();
        let first = segments.next()?;
        let (packages, mut components) = match first {
            "crate" => ([importer_identity.package.clone()].into(), vec![]),
            "self" => (
                [importer_identity.package.clone()].into(),
                importer_identity.path.clone(),
            ),
            "super" => {
                let mut base = importer_identity.path.clone();
                base.pop()?;
                while segments.peek() == Some(&"super") {
                    segments.next();
                    base.pop()?;
                }
                ([importer_identity.package.clone()].into(), base)
            }
            alias => (self.package_targets(importer, alias), vec![]),
        };
        components.extend(segments.map(str::to_owned));
        Some((packages, components))
    }

    fn package_targets(&self, importer: &ModuleHandle, name: &str) -> BTreeSet<PackageId> {
        let identity = self.identity(*importer);
        if let Some(scope) = self.environment.scope(identity) {
            return package_targets(Some(scope), identity, name);
        }
        self.package_alias(*importer, name)
            .or_else(|| (name == identity.package.0).then_some(&identity.package))
            .cloned()
            .into_iter()
            .collect()
    }

    fn declared_aliases(&self, importer: &ModuleIdentity) -> Option<&BTreeMap<String, PackageId>> {
        // Legacy scopes replace package edges, including when their alias map is empty.
        let scope = self
            .environment
            .scope(importer)
            .map(|scope| &scope.packages)
            .or_else(|| self.packages.scope(&importer.package))?;
        Some(&scope.dependency_aliases)
    }

    fn package_alias(&self, importer: ModuleHandle, name: &str) -> Option<&PackageId> {
        self.declared_aliases(self.identity(importer))
            .and_then(|aliases| aliases.get(name))
            .or_else(|| {
                self.bundled
                    .aliases
                    .get(name)
                    .filter(|package| self.bundled.allows(self, importer, package))
            })
    }

    pub(super) fn package_aliases(
        &self,
        importer: ModuleHandle,
    ) -> impl Iterator<Item = (&str, &PackageId)> + Clone {
        let declared = self.declared_aliases(self.identity(importer));
        declared
            .into_iter()
            .flatten()
            .map(|(name, package)| (name.as_str(), package))
            .chain(
                self.bundled
                    .aliases
                    .iter()
                    .filter_map(move |(&name, package)| {
                        (declared.is_none_or(|aliases| !aliases.contains_key(name))
                            && self.bundled.allows(self, importer, package))
                        .then_some((name, package))
                    }),
            )
    }

    pub(super) fn dependency_modules(&self, importer: &ModuleHandle) -> &BTreeSet<ModuleHandle> {
        self.module_dependencies
            .get(importer)
            .unwrap_or_else(|| self.bundled.dependencies(importer))
    }

    /// Aliases are private implicit roots, not copied into solved name tables.
    fn implicit_alias_tier(
        &self,
        names: &NameTable,
        name: &str,
        namespace: NameNamespace,
    ) -> Option<SmallVec<[BindingCandidate; 1]>> {
        if namespace != NameNamespace::Type {
            return None;
        }
        let unit = names.source_unit()?;
        self.definitions.module_identity(unit.module).ok()?;
        let package = self.package_alias(unit.module, name)?;
        let name = LocalName::new(name)?;
        let entry = names.entries.get(&name).map(|slots| &slots[namespace]);
        if entry.is_some_and(|entry| !entry.strong.is_empty() || !entry.globs.is_empty()) {
            return None;
        }
        let target = self.package_namespace(package)?;
        let mut tier = SmallVec::<[BindingCandidate; 1]>::new();
        if let Some(entry) = entry {
            tier.extend(entry.implicit.iter().cloned());
        }
        let offset = tier
            .iter()
            .position(|candidate| matches!(candidate.origin, BindingOrigin::Prelude(_)))
            .unwrap_or(tier.len());
        tier.insert(
            offset,
            candidate(
                unit,
                Some(ResolvedTarget::Namespace(target)),
                BindingOrigin::Package(package.clone()),
                Visibility::Private,
                None,
            ),
        );
        Some(tier)
    }

    fn scope_hit(&self, names: &NameTable, name: &str, namespace: NameNamespace) -> LookupResult {
        self.implicit_alias_tier(names, name, namespace)
            .map_or_else(
                || names.hit(name, namespace),
                |tier| NameTable::select(&tier, false),
            )
    }

    fn package_namespace(&self, package: &PackageId) -> Option<NamespaceId> {
        let root = self.definitions.lookup_module_path(package, &[])?;
        let prefix = NamespaceId::InstalledPrefix(root);
        match self.modules.get(&root).map(Vec::as_slice) {
            Some([unit]) => Some(NamespaceId::Module(*unit)),
            Some(_) => Some(prefix),
            None => self.namespaces.contains_key(&prefix).then_some(prefix),
        }
    }

    pub(super) fn namespace_names<'a>(
        &'a self,
        ns: &NamespaceId,
        names: &'a NameTable,
    ) -> impl Iterator<Item = &'a str> {
        let aliases = match ns {
            NamespaceId::Module(unit) => Some(self.package_aliases(unit.module)),
            _ => None,
        };
        names
            .entries
            .keys()
            .map(LocalName::as_str)
            .chain(
                aliases
                    .into_iter()
                    .flatten()
                    .filter_map(move |(alias, package)| {
                        let name = LocalName::new(alias)?;
                        (!names.entries.contains_key(&name)
                            && self.package_namespace(package).is_some())
                        .then_some(alias)
                    }),
            )
    }

    /// Syntactic facade/module edges survive even when a terminal name is missing.
    pub(crate) fn path_dependencies(
        &self,
        importer: &ModuleHandle,
        path: &[String],
        dependencies: &mut BTreeSet<ModuleHandle>,
    ) {
        let Some((packages, components)) = self.package_path(importer, path) else {
            return;
        };
        if packages.len() != 1 {
            return;
        }
        let package = packages.first().expect("one package");
        for identity in self.modules.keys() {
            if &self.identity(*identity).package == package
                && components.starts_with(&self.identity(*identity).path)
            {
                dependencies.insert(*identity);
            }
        }
    }
}

impl Default for NamespaceCatalog {
    fn default() -> Self {
        Self::new(
            DefinitionContext::new()
                .expect("identity capacity")
                .snapshot(),
            BTreeMap::new(),
            &PackageEnvironment::default(),
        )
    }
}
