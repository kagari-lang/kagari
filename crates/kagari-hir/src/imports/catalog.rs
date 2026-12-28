//! Snapshot-owned, unfiltered namespaces. Targets never carry member tables.

use crate::{
    collections::{HashMap, HashSet, PersistentMap},
    hir::path::PathNames,
    imports::declared::{SourceDeclarationId, SourceDeclarations, SourceKey},
    imports::scope::NameTable,
    imports::{
        BindingCandidate, BindingOrigin, DirectiveId, InstalledPrefixId, LocalName,
        ModuleImportFacts, ModuleNode, NamespaceId, ResolvedTarget, SourceDeclRef, SourceItem,
        SourceUnit,
        bindings::LookupOutcome,
        builder::candidate,
        project::Readers,
        solver::{ImportSolveError, Observation, PendingGlobs},
    },
    lower::LoweredModule,
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{DefinitionKind, ModuleIdentity, PackageId, definition::DefinitionId},
};
use kagari_source::package::{DependencyAliases, PackageEnvironment};
use kagari_types::{names::NameNamespace, visibility::Visibility};
use rpds::RedBlackTreeMapSync;
use smallvec::SmallVec;
use std::{
    cell::RefCell,
    collections::BTreeSet,
    iter, ptr,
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
    pub(super) id: CatalogId,
    declarations: PersistentMap<SourceUnit, Arc<SourceDeclarations>>,
    /// All exact source units grouped by logical module identity; multiple entries remain ambiguous.
    pub(crate) modules: RedBlackTreeMapSync<ModuleIdentity, Vec<SourceUnit>>,
    pub(super) prefixes: Arc<HashMap<ModuleIdentity, NamespaceId>>,
    /// Namespace identity to owner, shared name table and glob policy.
    pub(crate) namespaces: PersistentMap<NamespaceId, NamespaceTable>,
    /// One package projection, shared with the solver's draft catalog.
    pub(super) packages: Arc<PackageEnvironment>,
    /// One node per exact lowering. Reused nodes may already exist during solving.
    pub(super) nodes: PersistentMap<SourceUnit, ModuleNode>,
    /// Only a published catalog with unambiguous owners can be relocated.
    pub(super) readers: Option<Arc<Readers>>,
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
    pub fn hit(self) -> Option<LookupHit> {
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

/// Logical inputs survive relocation of physical source handles. Empty
/// spelling sets mean the reader enumerated the entire namespace.
pub(super) type Reads = HashMap<ModuleIdentity, HashSet<String>>;

/// Importer-relative access context supplied without mutating catalog tables.
#[derive(Clone, Copy)]
pub struct LookupContext<'a> {
    /// Exact source unit requesting access in this catalog.
    pub importer: &'a SourceUnit,
    avoid: Option<(DirectiveId, NameNamespace)>,
    draft: Option<DraftLookup<'a>>,
    reads: Option<&'a RefCell<Reads>>,
    public_only: bool,
}

impl<'a> LookupContext<'a> {
    pub fn new(importer: &'a SourceUnit) -> Self {
        Self {
            importer,
            draft: None,
            reads: None,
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

    pub(super) fn recording(mut self, reads: &'a RefCell<Reads>) -> Self {
        self.reads = Some(reads);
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
    pub(super) fn observe_member(
        &self,
        ctx: &LookupContext<'_>,
        namespace: NamespaceId,
        name: Option<&str>,
    ) {
        ctx.observe(Observation::Namespace(namespace));
        let Some(reads) = ctx.reads else { return };
        let Some(owner) = self.module_for_namespace(&namespace) else {
            return;
        };
        let mut reads = reads.borrow_mut();
        if let Some(name) = name
            && matches!(namespace, NamespaceId::Module(_))
        {
            if let Some(names) = reads.get_mut(owner) {
                if !names.is_empty() && !names.contains(name) {
                    names.insert(name.to_owned());
                }
            } else {
                reads.insert(owner.clone(), [name.to_owned()].into_iter().collect());
            }
        } else {
            reads.entry(owner.clone()).or_default().clear();
        }
    }

    /// Whether the package aliases and implicit lookup environments agree.
    pub fn same_packages(&self, other: &Self) -> bool {
        self.packages == other.packages
    }

    /// Borrows a catalog-owned namespace's logical owner and unfiltered scope.
    pub fn namespace_scope(
        &self,
        namespace: &NamespaceId,
    ) -> Option<(&ModuleIdentity, &NameTable)> {
        let table = self.namespaces.get(namespace)?;
        Some((&table.owner, &table.names))
    }

    /// Enumerates potential unqualified spellings, including package aliases
    /// contributed by this scope. Call lookup to establish the selected target.
    pub fn scope_spellings<'a>(&'a self, names: &'a NameTable) -> impl Iterator<Item = &'a str> {
        names
            .source_unit()
            .filter(|unit| self.current_scope(unit, names))
            .into_iter()
            .flat_map(|unit| self.namespace_names(&NamespaceId::Module(*unit), names))
    }

    /// Enumerates the written and implicit spellings of an exact namespace.
    /// The importer still needs to select its accessible member in each category.
    pub fn member_spellings<'a>(&'a self, ns: &NamespaceId) -> impl Iterator<Item = &'a str> {
        let ns = *ns;
        self.namespaces
            .get(&ns)
            .into_iter()
            .flat_map(move |table| self.namespace_names(&ns, &table.names))
    }

    /// Imports belonging to this exact lowering in the published graph.
    pub fn imports_for_unit(&self, unit: &SourceUnit) -> Option<&Arc<ModuleImportFacts>> {
        self.nodes.get(unit).map(|node| &node.imports)
    }

    pub(super) fn publish_unit(&mut self, unit: SourceUnit, imports: Arc<ModuleImportFacts>) {
        self.nodes.insert_mut(
            unit,
            ModuleNode {
                file: unit.file,
                revision: unit.revision,
                imports,
            },
        );
    }

    /// Borrow the immutable scoped declaration table retained by this catalog.
    pub fn source_declarations(&self, unit: &SourceUnit) -> Option<&Arc<SourceDeclarations>> {
        self.declarations.get(unit)
    }

    /// Returns the declaration identity for an exact address in this catalog.
    /// This checks membership, not access: callers must select the target via lookup.
    pub fn source_definition(&self, source: &SourceDeclRef) -> Option<&DefinitionId> {
        self.source_declarations(&source.unit)?
            .source_definition(source.item)
    }

    /// Checks a resolved Type reference or the type's actual declaration path.
    /// A miss still permits a public re-export under another name. Batch such
    /// misses through `any_exposed_type_definition` after checking direct paths.
    pub fn directly_reaches_type(
        &self,
        importer: &SourceUnit,
        definition: &DefinitionId,
        cancel: &CancellationToken,
    ) -> Result<bool, Cancelled> {
        cancel.check()?;
        if self.references_type(importer, definition) {
            return Ok(true);
        }
        let (Some(from), Some(name)) = (self.module_for_unit(importer), definition.name()) else {
            return Ok(false);
        };
        let module = definition.module();
        let own = (from.package() == module.package()).then_some("crate");
        let aliases = self
            .package_aliases(from)
            .filter_map(|(alias, package)| (package == module.package()).then_some(alias));
        let context = LookupContext::new(importer);
        for root in own.into_iter().chain(aliases) {
            let path = iter::once(root)
                .chain(module.segments())
                .chain(iter::once(name));
            if let Some(hit) = self
                .absolute_components(&context, path, NameNamespace::Type, cancel)?
                .hit()
                && let ResolvedTarget::Source(target) = hit.target
                && self.source_definition(&target) == Some(definition)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn references_type(&self, importer: &SourceUnit, definition: &DefinitionId) -> bool {
        let Some(facts) = self.imports_for_unit(importer) else {
            return false;
        };
        self.source_item(definition)
            .and_then(|source| facts.foreign_sources.get(&source))
            .is_some_and(|references| references.types)
    }

    pub(super) fn source_item(&self, definition: &DefinitionId) -> Option<SourceDeclRef> {
        let unit = self.source_unit(definition.module())?;
        let key = SourceDeclarationId::Definition(definition.clone());
        let SourceKey::Item(item) = self.declarations[&unit].key(&key)? else {
            return None;
        };
        Some(SourceDeclRef { unit, item })
    }

    pub fn member(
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

    pub fn named_definition(&self, name: &DefinitionId) -> Option<&DefinitionId> {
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

    pub(super) fn new(packages: &PackageEnvironment) -> Self {
        Self {
            id: CatalogId::fresh(),
            declarations: Default::default(),
            modules: Default::default(),
            prefixes: Arc::default(),
            namespaces: Default::default(),
            packages: Arc::new(packages.clone()),
            nodes: Default::default(),
            readers: None,
        }
    }

    pub(super) fn index_unit(
        &mut self,
        unit: SourceUnit,
        records: Arc<SourceDeclarations>,
    ) -> bool {
        let name = records.root().module();
        let first = if let Some(units) = self.modules.get_mut(name) {
            units.push(unit);
            false
        } else {
            self.modules.insert_mut(name.clone(), vec![unit]);
            true
        };
        self.declarations.insert_mut(unit, records);
        first
    }

    pub fn unit_for_lowering(&self, lowered: &LoweredModule) -> Option<SourceUnit> {
        let unit = SourceUnit::of(lowered, self.id);
        if unit.matches(lowered, self) {
            return Some(unit);
        }
        let retained = self.source_unit(lowered.source.module_identity())?;
        retained.matches(lowered, self).then_some(retained)
    }

    /// Retain the identity of an unchanged lowering before publishing its scope.
    pub(super) fn share_unit(&mut self, draft: SourceUnit, unit: SourceUnit) {
        let declarations = self.declarations[&draft].clone();
        self.replace_unit(draft, unit, declarations);
    }

    pub(super) fn replace_unit(
        &mut self,
        old: SourceUnit,
        unit: SourceUnit,
        declarations: Arc<SourceDeclarations>,
    ) {
        let owner = declarations.root().module();
        self.modules.get_mut(owner).expect("unique module")[0] = unit;
        self.declarations.remove_mut(&old);
        self.declarations.insert_mut(unit, declarations);
    }

    /// Resolves a source key only if this catalog contains the exact owning unit.
    pub fn module_for_unit(&self, unit: &SourceUnit) -> Option<&ModuleIdentity> {
        Some(self.source_declarations(unit)?.root().module())
    }

    /// Returns the logical owner of an existing namespace, including installed prefixes.
    pub fn module_for_namespace(&self, namespace: &NamespaceId) -> Option<&ModuleIdentity> {
        self.namespaces.get(namespace).map(|table| &table.owner)
    }

    pub fn installed_prefix(&self, module: &ModuleIdentity) -> Option<NamespaceId> {
        self.prefixes.get(module).copied()
    }

    pub(super) fn install_prefix(
        &mut self,
        identity: &ModuleIdentity,
        anchor: SourceUnit,
    ) -> NamespaceId {
        *Arc::make_mut(&mut self.prefixes)
            .entry(identity.clone())
            .or_insert_with(|| {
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

    pub fn allows(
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
        self.declarations.contains_key(unit)
    }

    // A consumer can keep its physical slots across changes to its imports.
    // Only the current scope can be paired with this catalog's lookup answers.
    fn current_scope(&self, unit: &SourceUnit, names: &NameTable) -> bool {
        self.valid(unit)
            && self
                .imports_for_unit(unit)
                .is_none_or(|facts| ptr::eq(names, facts.scope.as_ref()))
    }

    /// Resolves a syntax-owned Native type directly by its canonical source owner.
    /// This does not expose the type to written paths or add a package alias.
    pub fn language_native_source(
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
        self.observe_member(ctx, *ns, Some(name));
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
        Ok(self.lookup_in_table(ctx, ns, table, name, namespace))
    }

    // Whole-namespace imports have already selected a current table and
    // recorded a read of all its names. Keep selection and visibility here.
    pub(super) fn lookup_in_table(
        &self,
        ctx: &LookupContext<'_>,
        ns: &NamespaceId,
        table: &NamespaceTable,
        name: &str,
        namespace: NameNamespace,
    ) -> LookupResult {
        self.select_member(ctx, ns, table, name, namespace, |outcome, candidates| {
            NameTable::describe(outcome, candidates.iter().copied())
        })
    }

    fn select_member<T>(
        &self,
        ctx: &LookupContext<'_>,
        ns: &NamespaceId,
        table: &NamespaceTable,
        name: &str,
        namespace: NameNamespace,
        project: impl FnOnce(LookupOutcome, &[&BindingCandidate]) -> T,
    ) -> T {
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
            return project(LookupOutcome::Pending, &[]);
        }
        let Some((candidates, strong)) = selected else {
            return project(LookupOutcome::Absent, &[]);
        };
        if strong
            && candidates.len() > 1
            && candidates
                .iter()
                .any(|candidate| candidate.resolution == LookupOutcome::Pending)
        {
            return project(LookupOutcome::Pending, &[]);
        }
        if strong && candidates.len() > 1 {
            let original: SmallVec<[_; 1]> = candidates.iter().collect();
            return project(LookupOutcome::Ambiguous, &original);
        }
        let mut has_admitted = false;
        let acyclic = candidates
            .iter()
            .filter(|candidate| self.admits(ctx, candidate))
            .inspect(|_| has_admitted = true)
            .filter(|candidate| {
                ctx.avoid
                    .as_ref()
                    .is_none_or(|key| !candidate.support.contains(key))
            })
            .collect::<SmallVec<[_; 1]>>();
        if !has_admitted {
            let original: SmallVec<[_; 1]> = candidates.iter().collect();
            return project(LookupOutcome::Inaccessible, &original);
        }
        if acyclic.is_empty() {
            return project(LookupOutcome::Pending, &[]);
        }
        project(
            NameTable::outcome(acyclic.iter().copied(), strong),
            &acyclic,
        )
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
            ResolvedTarget::Source(source) | ResolvedTarget::UnitConstructor(source)
                if !self.valid(&source.unit) =>
            {
                NamespaceResult::StaleSource
            }
            ResolvedTarget::UnitConstructor(_) => NamespaceResult::NotNamespace,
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
        path: &[&str],
        namespace: NameNamespace,
        cancel: &CancellationToken,
    ) -> Result<LookupResult, Cancelled> {
        self.absolute_components(ctx, path.iter().copied(), namespace, cancel)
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
        let Some((package, components, base)) = self.package_path(importer, path) else {
            return Ok(LookupResult::Missing);
        };
        for end in 0..=components.len() {
            let Ok(identity) = ModuleIdentity::new(package.clone(), &components[..end]) else {
                continue;
            };
            if let Some(units) = self.modules.get(&identity) {
                // Before the first physical module, shorter written paths
                // start at the installed prefix instead. Its longest walk
                // observes every shorter lookup under the same exclusion.
                if end > base.max(1) && ctx.draft.is_some() && namespace == NameNamespace::Type {
                    self.resolve_virtual(ctx, package, &components[..end - 1], namespace, cancel)?;
                }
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
        self.resolve_virtual(ctx, package, &components, namespace, cancel)
    }

    fn resolve_virtual(
        &self,
        ctx: &LookupContext<'_>,
        package: &PackageId,
        components: &[&str],
        namespace: NameNamespace,
        cancel: &CancellationToken,
    ) -> Result<LookupResult, Cancelled> {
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
                components.iter().copied(),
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
                    cancel.check()?;
                    let namespace = NamespaceId::Module(*unit);
                    self.observe_member(ctx, namespace, Some(name));
                    let Some(table) = self.namespaces.get(&namespace) else {
                        continue;
                    };
                    let access = self.select_member(
                        ctx,
                        &namespace,
                        table,
                        name,
                        NameNamespace::Type,
                        |outcome, _| outcome,
                    );
                    if access == LookupOutcome::Inaccessible {
                        return Ok(false);
                    }
                }
            }
            current = parent;
        }
        Ok(true)
    }

    /// Tests reachable foreign type identities supplied without a written source path.
    /// Re-exported bindings can expose a declaration whose defining module is private.
    /// Stops at the first match. An identity may be reached through several aliases.
    pub fn any_exposed_type_definition(
        &self,
        names: &NameTable,
        mut matches: impl FnMut(&DefinitionId) -> bool,
        cancel: &CancellationToken,
    ) -> Result<bool, Cancelled> {
        let Some(unit) = names
            .unit
            .as_ref()
            .filter(|unit| self.current_scope(unit, names))
        else {
            return Ok(false);
        };
        let ctx = LookupContext::new(unit);
        let mut pending = self
            .namespace_names(&NamespaceId::Module(*unit), names)
            .flat_map(|name| {
                NameNamespace::ALL.into_iter().filter_map(move |namespace| {
                    self.select_scope(names, name, namespace, |outcome, _| {
                        outcome.target().copied()
                    })
                })
            })
            .collect::<Vec<_>>();
        let mut seen = HashSet::default();
        self.add_package_namespaces(&ctx, &mut pending, cancel)?;
        while let Some(target) = pending.pop() {
            cancel.check()?;
            if let ResolvedTarget::Source(source) = &target
                && source.unit != *unit
                && source.item.namespace() == NameNamespace::Type
                && let Some(definition) = self.source_definition(source)
                && matches(definition)
            {
                return Ok(true);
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
                        cancel.check()?;
                        if let Some(target) =
                            self.select_member(&ctx, &ns, table, name, namespace, |outcome, _| {
                                outcome.target().copied()
                            })
                        {
                            pending.push(target);
                        }
                    }
                }
            }
        }
        Ok(false)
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

    pub fn lookup_name(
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
        self.lookup_components(names, root, suffix, namespace, None, cancel)
    }

    /// Compiler-synthesized names start at the installed package alias.
    /// Module accessibility and member visibility still apply.
    pub fn resolve_absolute(
        &self,
        names: &NameTable,
        path: PathNames<'_>,
        namespace: NameNamespace,
        cancel: &CancellationToken,
    ) -> Option<LookupHit> {
        self.lookup_absolute_recording(names, path, namespace, None, cancel)
            .ok()?
            .hit()
    }

    pub(super) fn lookup_absolute_recording(
        &self,
        names: &NameTable,
        path: PathNames<'_>,
        namespace: NameNamespace,
        reads: Option<&RefCell<Reads>>,
        cancel: &CancellationToken,
    ) -> Result<LookupResult, Cancelled> {
        let Some(unit) = &names.unit else {
            return Ok(LookupResult::Missing);
        };
        if !self.current_scope(unit, names) {
            return Ok(LookupResult::StaleSource);
        }
        let mut ctx = LookupContext::new(unit);
        ctx.reads = reads;
        self.absolute_components(&ctx, path.iter(), namespace, cancel)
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

    pub fn lookup_path(
        &self,
        names: &NameTable,
        path: PathNames<'_>,
        namespace: NameNamespace,
        cancel: &CancellationToken,
    ) -> Result<LookupResult, Cancelled> {
        self.lookup_path_recording(names, path, namespace, None, cancel)
    }

    pub(super) fn lookup_path_recording(
        &self,
        names: &NameTable,
        path: PathNames<'_>,
        namespace: NameNamespace,
        reads: Option<&RefCell<Reads>>,
        cancel: &CancellationToken,
    ) -> Result<LookupResult, Cancelled> {
        let mut segments = path.iter();
        let root = segments.next().unwrap_or_default();
        let suffix = (segments.len() != 0).then_some(segments);
        self.lookup_components(names, root, suffix, namespace, reads, cancel)
    }

    fn lookup_components<'a>(
        &'a self,
        names: &NameTable,
        root: &'a str,
        suffix: Option<impl Iterator<Item = &'a str>>,
        namespace: NameNamespace,
        reads: Option<&RefCell<Reads>>,
        cancel: &CancellationToken,
    ) -> Result<LookupResult, Cancelled> {
        let Some(unit) = &names.unit else {
            return Ok(LookupResult::Missing);
        };
        if !self.current_scope(unit, names) {
            return Ok(LookupResult::StaleSource);
        }
        let mut ctx = LookupContext::new(unit);
        ctx.reads = reads;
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
        let package = importer.package();
        let root = ModuleIdentity::root(package.clone());
        for (identity, units) in self
            .modules
            .range(root..)
            .take_while(|(identity, _)| identity.package() == package)
        {
            cancel.check()?;
            if let [unit] = units.as_slice()
                && self.module_accessible(ctx, identity, cancel)?
            {
                pending.push(ResolvedTarget::Namespace(NamespaceId::Module(*unit)));
            }
        }
        for (_, dependency) in self.package_aliases(importer) {
            cancel.check()?;
            if dependency != package
                && let Some(unit) = self.source_unit(&ModuleIdentity::root(dependency.clone()))
            {
                pending.push(ResolvedTarget::Namespace(NamespaceId::Module(unit)));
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
    ) -> Option<(&'a PackageId, Vec<&'a str>, usize)> {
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
        let base = components.len();
        components.extend(segments);
        Some((package, components, base))
    }

    fn declared_aliases(&self, importer: &ModuleIdentity) -> Option<&DependencyAliases> {
        let scope = self.packages.scope(importer.package())?;
        Some(&scope.dependency_aliases)
    }

    fn package_alias(&self, importer: &ModuleIdentity, name: &str) -> Option<&PackageId> {
        self.declared_aliases(importer)?.get(name)
    }

    fn package_aliases(
        &self,
        importer: &ModuleIdentity,
    ) -> impl Iterator<Item = (&str, &PackageId)> {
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
        if !LocalName::valid(name) {
            return None;
        }
        let entry = names.entry(name, namespace);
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
        self.select_scope(names, name, namespace, |outcome, candidates| {
            NameTable::describe(outcome, candidates.iter())
        })
    }

    pub(super) fn select_scope<T>(
        &self,
        names: &NameTable,
        name: &str,
        namespace: NameNamespace,
        project: impl FnOnce(LookupOutcome, &[BindingCandidate]) -> T,
    ) -> T {
        let aliases = self.implicit_alias_tier(names, name, namespace);
        let (candidates, strong) = aliases
            .as_deref()
            .map(|tier| (tier, false))
            .or_else(|| names.candidates(name, namespace))
            .unwrap_or((&[], false));
        project(NameTable::outcome(candidates.iter(), strong), candidates)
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
    ) -> impl Iterator<Item = &'a str> + use<'a> {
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
                        (LocalName::valid(alias)
                            && !names.entries.contains_key(alias)
                            && self.package_namespace(package).is_some())
                        .then_some(alias)
                    }),
            )
    }

    /// Syntactic facade/module edges survive even when a terminal name is missing.
    pub(crate) fn path_dependencies(
        &self,
        importer: &SourceUnit,
        path: &[&str],
        dependencies: &mut BTreeSet<ModuleIdentity>,
    ) {
        let Some((package, components, _)) = self
            .module_for_unit(importer)
            .and_then(|owner| self.package_path(owner, path.iter().copied()))
        else {
            return;
        };
        // Missing intermediate modules can still have installed descendants.
        for end in 0..=components.len() {
            let Ok(prefix) = ModuleIdentity::new(package.clone(), &components[..end]) else {
                break;
            };
            if let Some((owner, _)) = self.modules.get_key_value(&prefix) {
                dependencies.insert(owner.clone());
            }
        }
    }
}

impl Default for NamespaceCatalog {
    fn default() -> Self {
        Self::new(&PackageEnvironment::default())
    }
}
