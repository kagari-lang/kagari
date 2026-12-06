//! Snapshot-owned, unfiltered namespaces. Targets never carry member tables.

use crate::{
    collections::{HashMap, HashSet},
    declarations::{DeclarationBudget, SourceDeclarations},
    hir::path::PathNames,
    imports::{
        BindingCandidate, BindingOrigin, DirectiveId, InstalledPrefixId, LocalName, NamespaceId,
        ResolvedTarget, SourceDeclRef, SourceItem, SourceUnit,
        bindings::LookupOutcome,
        builder::candidate,
        solver::{ImportSolveError, Observation, PendingGlobs},
    },
    lower::LoweredModule,
    resolver::{resolved::ResolvedName, table::NameTable},
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{DefinitionKind, ModuleIdentity, PackageId, definition::DefinitionId},
};
use kagari_source::package::PackageEnvironment;
use kagari_types::{names::NameNamespace, visibility::Visibility};
use smallvec::SmallVec;
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    iter,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

/// Distinguishes independently constructed catalogs, even for the same lowering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct CatalogId(u64);

impl CatalogId {
    pub(super) fn fresh() -> Self {
        static NEXT_CATALOG: AtomicU64 = AtomicU64::new(1);
        Self(
            NEXT_CATALOG
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
                .expect("namespace catalog identity exhausted"),
        )
    }
}

/// Unfiltered member candidates for one namespace and its glob-expansion policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamespaceTable {
    /// Logical owner used when constructing/accessing this namespace.
    pub owner: ModuleIdentity,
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
    id: CatalogId,
    declarations: HashMap<SourceUnit, Arc<SourceDeclarations>>,
    pub(crate) remaining_declarations: DeclarationBudget,
    /// All exact source units grouped by logical module identity; multiple entries remain ambiguous.
    pub(crate) modules: BTreeMap<ModuleIdentity, Vec<SourceUnit>>,
    prefixes: HashMap<ModuleIdentity, NamespaceId>,
    unit_owners: Arc<HashMap<SourceUnit, ModuleIdentity>>,
    /// Namespace identity to owner, shared name table and glob policy.
    pub(crate) namespaces: HashMap<NamespaceId, NamespaceTable>,
    /// One package projection, shared with the solver's draft catalog.
    packages: Arc<PackageEnvironment>,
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
    /// Exact source unit requesting access in this catalog.
    pub importer: &'a SourceUnit,
    avoid: Option<(DirectiveId, NameNamespace)>,
    draft: Option<DraftLookup<'a>>,
    public_only: bool,
}

impl<'a> LookupContext<'a> {
    pub fn new(importer: &'a SourceUnit) -> Self {
        Self {
            importer,
            draft: None,
            avoid: None,
            public_only: false,
        }
    }

    pub(super) fn draft(
        importer: &'a SourceUnit,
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

    pub(super) fn public_only(mut self) -> Self {
        self.public_only = true;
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
    /// Borrow the immutable scoped declaration table retained by this catalog.
    pub(crate) fn source_declarations(
        &self,
        unit: &SourceUnit,
    ) -> Option<&Arc<SourceDeclarations>> {
        self.declarations.get(unit)
    }

    /// Returns the declaration identity for an exact address in this catalog.
    /// This checks membership, not access: callers must select the target via lookup.
    pub fn source_definition(&self, source: &SourceDeclRef) -> Option<&DefinitionId> {
        self.source_declarations(&source.unit)?
            .source_definition(source.item)
    }

    /// Projects a graph lookup target to its semantic name. Only the exact
    /// owning unit can use a local declaration slot.
    pub fn resolved_name(
        &self,
        target: &ResolvedTarget,
        importer: Option<&SourceUnit>,
    ) -> Option<ResolvedName> {
        match target {
            ResolvedTarget::Namespace(ns) => self
                .namespaces
                .contains_key(ns)
                .then_some(ResolvedName::Namespace(*ns)),
            ResolvedTarget::Source(source) => {
                let declarations = self.source_declarations(&source.unit)?;
                if importer == Some(&source.unit)
                    && let Some(local) = source.item.local()
                {
                    return Some(local);
                }
                declarations
                    .source_definition(source.item)
                    .cloned()
                    .map(ResolvedName::Definition)
            }
        }
    }

    pub(crate) fn member(
        &self,
        owner: &DefinitionId,
        kind: DefinitionKind,
        name: &str,
        occurrence: u32,
    ) -> Option<&DefinitionId> {
        let unit = self.source_unit(owner.module())?;
        self.declarations
            .get(&unit)?
            .member(owner, kind, name, occurrence)
    }

    pub(crate) fn named_definition(&self, name: &DefinitionId) -> Option<&DefinitionId> {
        let unit = self.source_unit(name.module())?;
        let declarations = self.declarations.get(&unit)?;
        if name.is_root() {
            return Some(declarations.root());
        }
        declarations.member(
            name.parent()?,
            name.kind()?,
            name.name()?,
            name.occurrence()?,
        )
    }

    pub(super) fn new(
        id: CatalogId,
        declarations: HashMap<SourceUnit, Arc<SourceDeclarations>>,
        remaining_declarations: DeclarationBudget,
        modules: BTreeMap<ModuleIdentity, Vec<SourceUnit>>,
        packages: &PackageEnvironment,
    ) -> Self {
        let unit_owners = modules
            .iter()
            .flat_map(|(identity, units)| units.iter().map(|unit| (*unit, identity.clone())))
            .collect();
        Self {
            id,
            declarations,
            remaining_declarations,
            modules,
            unit_owners: Arc::new(unit_owners),
            prefixes: HashMap::default(),
            namespaces: HashMap::default(),
            packages: Arc::new(packages.clone()),
        }
    }

    pub(crate) fn unit_for_lowering(&self, lowered: &LoweredModule) -> Option<SourceUnit> {
        let unit = SourceUnit::of(lowered, self.id);
        unit.matches(lowered, self).then_some(unit)
    }

    /// Resolves a source key only if this catalog contains the exact owning unit.
    pub fn module_for_unit(&self, unit: &SourceUnit) -> Option<&ModuleIdentity> {
        self.unit_owners.get(unit)
    }

    /// Returns the logical owner of an existing namespace, including installed prefixes.
    pub fn module_for_namespace(&self, namespace: &NamespaceId) -> Option<&ModuleIdentity> {
        self.namespaces.get(namespace).map(|table| &table.owner)
    }

    pub(super) fn install_prefix(
        &mut self,
        identity: &ModuleIdentity,
        anchor: SourceUnit,
    ) -> NamespaceId {
        *self.prefixes.entry(identity.clone()).or_insert_with(|| {
            NamespaceId::InstalledPrefix(InstalledPrefixId {
                anchor,
                depth: u8::try_from(identity.path_len()).expect("module path depth"),
            })
        })
    }

    /// Returns this catalog's exact source key for a unique logical module.
    pub fn source_unit(&self, identity: &ModuleIdentity) -> Option<SourceUnit> {
        let [unit] = self.modules.get(identity)?.as_slice() else {
            return None;
        };
        Some(*unit)
    }

    pub(crate) fn allows(
        &self,
        visibility: Visibility,
        owner: &SourceUnit,
        accessor: &SourceUnit,
    ) -> bool {
        let (Some(owner), Some(accessor)) =
            (self.module_for_unit(owner), self.module_for_unit(accessor))
        else {
            return false;
        };
        visibility.allows(owner, accessor)
    }

    fn admits(&self, ctx: &LookupContext<'_>, candidate: &BindingCandidate) -> bool {
        if ctx.public_only {
            candidate.visibility == Visibility::Public && self.valid(&candidate.owner)
        } else {
            self.allows(candidate.visibility, &candidate.owner, ctx.importer)
        }
    }

    pub(crate) fn valid(&self, unit: &SourceUnit) -> bool {
        self.module_for_unit(unit).is_some()
    }

    /// Resolves a syntax-owned Native type directly by its canonical source owner.
    /// This does not expose the type to written paths or add a package alias.
    pub(crate) fn language_native_source(
        &self,
        declaration: &DefinitionId,
        cancel: &CancellationToken,
    ) -> Result<Option<SourceUnit>, Cancelled> {
        let (Some(unit), Some(name)) = (self.source_unit(declaration.module()), declaration.name())
        else {
            return Ok(None);
        };
        if declaration.depth() != 1
            || declaration.kind() != Some(DefinitionKind::NativeType)
            || declaration.occurrence() != Some(0)
        {
            return Ok(None);
        }
        let target = self.lookup_member(
            &LookupContext::new(&unit).public_only(),
            &NamespaceId::Module(unit),
            name,
            NameNamespace::Type,
            cancel,
        )?;
        Ok(match target.hit().map(|hit| hit.target) {
            Some(ResolvedTarget::Source(source))
                if source.unit == unit && matches!(source.item, SourceItem::NativeType(_)) =>
            {
                Some(unit)
            }
            _ => None,
        })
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
        if !self.valid(ctx.importer) {
            return Ok(LookupResult::StaleSource);
        }
        if let NamespaceId::InstalledPrefix(prefix) = ns
            && !self.valid(&prefix.anchor)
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
                .any(|candidate| self.admits(ctx, candidate))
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
            .filter(|candidate| self.admits(ctx, candidate))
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
        if !self.valid(ctx.importer) {
            return Ok(NamespaceResult::StaleSource);
        }
        Ok(match target {
            ResolvedTarget::Namespace(ns) => match ns {
                NamespaceId::InstalledPrefix(prefix) if !self.valid(&prefix.anchor) => {
                    NamespaceResult::StaleSource
                }
                NamespaceId::Module(unit) if !self.valid(unit) => NamespaceResult::StaleSource,
                NamespaceId::Associated(source) if !self.valid(&source.unit) => {
                    NamespaceResult::StaleSource
                }
                _ if self.namespaces.contains_key(ns) => NamespaceResult::Found(*ns),
                _ => NamespaceResult::NotNamespace,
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

    fn resolve_components<'a>(
        &self,
        ctx: &LookupContext<'_>,
        mut root: LookupResult,
        suffix: impl Iterator<Item = &'a str>,
        namespace: NameNamespace,
        cancel: &CancellationToken,
    ) -> Result<LookupResult, Cancelled> {
        let mut components = suffix.filter(|c| !c.is_empty()).peekable();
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
        self.absolute_components(ctx, path.iter().map(String::as_str), namespace, cancel)
    }

    fn absolute_components<'a>(
        &'a self,
        ctx: &LookupContext<'_>,
        path: impl Iterator<Item = &'a str>,
        namespace: NameNamespace,
        cancel: &CancellationToken,
    ) -> Result<LookupResult, Cancelled> {
        cancel.check()?;
        ctx.observe(Observation::InputUniverse);
        let Some(importer) = self.module_for_unit(ctx.importer) else {
            return Ok(LookupResult::StaleSource);
        };
        let Some((package, components)) = self.package_path(importer, path) else {
            return Ok(LookupResult::Missing);
        };
        for end in 0..=components.len() {
            let Ok(identity) = ModuleIdentity::new(package.clone(), &components[..end]) else {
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
                let result = self.resolve_components(
                    ctx,
                    root,
                    components[end..].iter().copied(),
                    namespace,
                    cancel,
                )?;
                let terminal = ModuleIdentity::new(package.clone(), &components).ok();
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
        let root = ModuleIdentity::root(package.clone());
        if let Some(&prefix) = self
            .prefixes
            .get(&root)
            .filter(|prefix| self.namespaces.contains_key(prefix))
        {
            if components.is_empty() && namespace == NameNamespace::Value {
                return Ok(LookupResult::Missing);
            }
            return self.resolve_components(
                ctx,
                LookupResult::Found(LookupHit {
                    support: HashSet::default(),
                    namespace: NameNamespace::Type,
                    target: ResolvedTarget::Namespace(prefix),
                    via: vec![],
                }),
                components.into_iter(),
                namespace,
                cancel,
            );
        }
        Ok(LookupResult::Missing)
    }

    pub(super) fn module_accessible(
        &self,
        ctx: &LookupContext<'_>,
        identity: &ModuleIdentity,
        cancel: &CancellationToken,
    ) -> Result<bool, Cancelled> {
        let mut current = identity.clone();
        while let Some(parent) = current.parent() {
            cancel.check()?;
            let name = current.last_segment().expect("child");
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
            current = parent;
        }
        Ok(true)
    }

    /// Collects foreign declarations reachable through scope bindings and accessible namespaces, guarding namespace cycles.
    pub(crate) fn reachable_sources(
        &self,
        names: &NameTable,
        cancel: &CancellationToken,
    ) -> Result<HashSet<SourceDeclRef>, Cancelled> {
        let Some(unit) = names.unit.as_ref().filter(|unit| self.valid(unit)) else {
            return Ok(HashSet::default());
        };
        let ctx = LookupContext::new(unit);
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
        let (root, suffix) = name.split_once("::").unwrap_or((name, ""));
        // A nonempty textual suffix selects the type namespace even if traversal
        // skips all of its components.
        let suffix = (!suffix.is_empty()).then(|| suffix.split("::"));
        self.lookup_components(names, root, suffix, namespace, cancel)
    }

    /// Resolves borrowed names, including paths whose terminal is stored separately.
    pub fn resolve_path(
        &self,
        names: &NameTable,
        path: PathNames<'_>,
        namespace: NameNamespace,
        cancel: &CancellationToken,
    ) -> Option<LookupHit> {
        self.lookup_path(names, path, namespace, cancel).ok()?.hit()
    }

    pub(crate) fn lookup_path(
        &self,
        names: &NameTable,
        path: PathNames<'_>,
        namespace: NameNamespace,
        cancel: &CancellationToken,
    ) -> Result<LookupResult, Cancelled> {
        let mut segments = path.iter();
        let root = segments.next().unwrap_or_default();
        let suffix = (segments.len() != 0).then_some(segments);
        self.lookup_components(names, root, suffix, namespace, cancel)
    }

    fn lookup_components<'a>(
        &'a self,
        names: &NameTable,
        root: &'a str,
        suffix: Option<impl Iterator<Item = &'a str>>,
        namespace: NameNamespace,
        cancel: &CancellationToken,
    ) -> Result<LookupResult, Cancelled> {
        let Some(unit) = &names.unit else {
            return Ok(LookupResult::Missing);
        };
        if !self.valid(unit) {
            return Ok(LookupResult::StaleSource);
        }
        let ctx = LookupContext::new(unit);
        let root_namespace = if suffix.is_some() {
            NameNamespace::Type
        } else {
            namespace
        };
        let result = self.scope_hit(names, root, root_namespace);
        let suffix = suffix.into_iter().flatten();
        if matches!(result, LookupResult::Missing) {
            self.absolute_components(&ctx, iter::once(root).chain(suffix), namespace, cancel)
        } else {
            self.resolve_components(&ctx, result, suffix, namespace, cancel)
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
        let Some(importer) = self.module_for_unit(ctx.importer) else {
            return Ok(());
        };
        let dependency_aliases = self.package_aliases(importer);
        for (identity, units) in &self.modules {
            cancel.check()?;
            let own = identity.package() == importer.package();
            let direct = dependency_aliases
                .clone()
                .any(|(_, package)| package == identity.package());
            if (own || (direct && identity.is_root()))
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
    fn package_path<'a>(
        &'a self,
        identity: &'a ModuleIdentity,
        path: impl Iterator<Item = &'a str>,
    ) -> Option<(&'a PackageId, Vec<&'a str>)> {
        let mut segments = path.filter(|segment| !segment.is_empty()).peekable();
        let (package, mut components) = match segments.next()? {
            "crate" => (identity.package(), vec![]),
            "self" => (identity.package(), identity.segments().collect()),
            "super" => {
                let mut base = identity.segments();
                base.next_back()?;
                while segments.peek() == Some(&"super") {
                    segments.next();
                    base.next_back()?;
                }
                (identity.package(), base.collect())
            }
            name => (
                self.package_alias(identity, name).or_else(|| {
                    (name == identity.package().as_str()).then_some(identity.package())
                })?,
                vec![],
            ),
        };
        components.extend(segments);
        Some((package, components))
    }

    fn declared_aliases(&self, importer: &ModuleIdentity) -> Option<&BTreeMap<String, PackageId>> {
        let scope = self.packages.scope(importer.package())?;
        Some(&scope.dependency_aliases)
    }

    fn package_alias(&self, importer: &ModuleIdentity, name: &str) -> Option<&PackageId> {
        self.declared_aliases(importer)?.get(name)
    }

    fn package_aliases(
        &self,
        importer: &ModuleIdentity,
    ) -> impl Iterator<Item = (&str, &PackageId)> + Clone {
        self.declared_aliases(importer)
            .into_iter()
            .flatten()
            .map(|(name, package)| (name.as_str(), package))
    }

    pub(super) fn source_prelude(
        &self,
        importer: &ModuleIdentity,
    ) -> Result<Option<SourceUnit>, ImportSolveError> {
        let package = importer.package();
        let Some(prelude) = self
            .packages
            .scope(package)
            .and_then(|scope| scope.prelude.as_ref())
        else {
            return Ok(None);
        };
        let units = self.modules.get(prelude);
        let problem = match units.map(Vec::as_slice) {
            Some([unit]) => return Ok(Some(*unit)),
            Some(_) => "ambiguous",
            None => "missing",
        };
        Err(ImportSolveError::Packages(format!(
            "selected prelude {prelude} for {package} is {problem}"
        )))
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
        let package = self.package_alias(self.module_for_unit(unit)?, name)?;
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
        let root = ModuleIdentity::root(package.clone());
        self.source_unit(&root)
            .map(NamespaceId::Module)
            .or_else(|| {
                self.prefixes
                    .get(&root)
                    .copied()
                    .filter(|prefix| self.namespaces.contains_key(prefix))
            })
    }

    pub(super) fn namespace_names<'a>(
        &'a self,
        ns: &NamespaceId,
        names: &'a NameTable,
    ) -> impl Iterator<Item = &'a str> {
        let aliases = match ns {
            NamespaceId::Module(unit) => self
                .module_for_unit(unit)
                .map(|owner| self.package_aliases(owner)),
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
        importer: &SourceUnit,
        path: &[String],
        dependencies: &mut BTreeSet<ModuleIdentity>,
    ) {
        let Some((package, components)) = self
            .module_for_unit(importer)
            .and_then(|owner| self.package_path(owner, path.iter().map(String::as_str)))
        else {
            return;
        };
        for owner in self.modules.keys() {
            if owner.package() == package
                && owner
                    .segments()
                    .eq(components.iter().copied().take(owner.path_len()))
            {
                dependencies.insert(owner.clone());
            }
        }
    }
}

impl Default for NamespaceCatalog {
    fn default() -> Self {
        Self::new(
            CatalogId::fresh(),
            HashMap::default(),
            DeclarationBudget::default(),
            BTreeMap::new(),
            &PackageEnvironment::default(),
        )
    }
}
