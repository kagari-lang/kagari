//! Immutable import syntax, scope bindings and qualified namespace identities.
use crate::{
    collections::{HashMap, HashSet},
    hir::{
        ids::{
            ConstId, EnumId, FunctionId, LoweringId, ModuleId, NativeTypeId, StaticId, StructId,
            TraitId, TypeAliasId, VariantId,
        },
        item::module::ImportPath,
    },
    imports::bindings::{LookupOutcome, PerNamespace},
    imports::scope::NameTable,
    lower::LoweredModule,
};
use kagari_base::identity::{ModuleIdentity, PackageId, definition::DefinitionId};
use kagari_source::{
    diagnostic::Diagnostic,
    identity::{FileId, FileSpan, Revision},
};
use kagari_types::{names::NameNamespace, visibility::Visibility};
use std::{borrow::Borrow, collections::BTreeSet, sync::Arc};

pub mod bindings;
mod builder;
pub mod catalog;
pub mod collect;
pub mod declared;

mod participation;
mod project;
mod resolve;
pub mod scope;
pub mod solver;

/// Identity of one logical source module in one immutable lowering.
///
/// The catalog resolves this key to its logical module. `file` identifies the source-database entry,
/// `revision` distinguishes its text version, and the historic `arena` field stores
/// the lowering identity. Inline modules may share a physical origin while having distinct
/// logical/source-unit identities. One unit is not the entire source program.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SourceUnit {
    // Prevent independently owned catalogs from accepting each other’s lowering keys.
    catalog: catalog::CatalogId,
    /// Source-database identity for this logical source unit.
    pub file: FileId,
    /// Revision of the source used for this lowering.
    pub revision: Revision,
    /// Identity of the lowering whose local IDs this unit qualifies.
    pub arena: LoweringId,
}

impl SourceUnit {
    fn of(lowered: &LoweredModule, catalog: catalog::CatalogId) -> Self {
        Self {
            catalog,
            file: lowered.source.id(),
            revision: lowered.source.revision(),
            arena: lowered.module.nodes.arena(),
        }
    }

    /// Checks the complete identity before local IDs may index the supplied lowering.
    pub fn matches(&self, lowered: &LoweredModule, catalog: &catalog::NamespaceCatalog) -> bool {
        catalog.module_for_unit(self) == Some(lowered.source.module_identity())
            && self.file == lowered.source.id()
            && self.revision == lowered.source.revision()
            && self.arena == lowered.module.nodes.arena()
    }
}

/// A declaration handle inside a qualified source unit; excludes imports and module headers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SourceItem {
    /// A local `TypeAliasId` interpreted in the enclosing `SourceDeclRef.unit`.
    TypeAlias(TypeAliasId),
    /// A local `FunctionId` interpreted in the enclosing `SourceDeclRef.unit`.
    Function(FunctionId),
    /// A local `ConstId` interpreted in the enclosing `SourceDeclRef.unit`.
    Const(ConstId),
    /// A local `StaticId` interpreted in the enclosing `SourceDeclRef.unit`.
    Static(StaticId),
    /// A local `StructId` interpreted in the enclosing `SourceDeclRef.unit`.
    Struct(StructId),
    /// A local `EnumId` interpreted in the enclosing `SourceDeclRef.unit`.
    Enum(EnumId),
    /// A local `NativeTypeId` interpreted in the enclosing `SourceDeclRef.unit`.
    NativeType(NativeTypeId),
    /// A local `TraitId` interpreted in the enclosing `SourceDeclRef.unit`.
    Trait(TraitId),
    /// A local `VariantId` interpreted in the enclosing `SourceDeclRef.unit`.
    Variant(VariantId),
}

impl SourceItem {
    pub(crate) fn namespace(self) -> NameNamespace {
        match self {
            Self::Function(_) | Self::Const(_) | Self::Static(_) | Self::Variant(_) => {
                NameNamespace::Value
            }
            Self::TypeAlias(_)
            | Self::Struct(_)
            | Self::Enum(_)
            | Self::NativeType(_)
            | Self::Trait(_) => NameNamespace::Type,
        }
    }
}

/// An exact declaration address for graph membership, navigation and admission.
/// Semantic consumers use the definition identity projected by the catalog.
///
/// ```text
/// use pkg::math::sum as add;
/// app NameTable["add"] -> candidate.target = Source(SourceDeclRef)
/// SourceDeclRef
/// +-- unit: { catalog, file, revision, arena }
/// `-- item: Function(f)
///
/// lookup source unit -> check it matches retained LoweredModule
///                    -> math.module.headers.functions[f.index()]
/// ```
///
/// Aliases and re-exports retain this same target. The local function ID must never
/// index `app`'s function vector. Consumers verify the exact source unit before indexing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SourceDeclRef {
    /// Complete identity of the lowering that owns the declaration.
    pub unit: SourceUnit,
    /// Local declaration handle interpreted only in `unit`.
    pub item: SourceItem,
}

/// A free function edit that may change its callable signature.
pub struct FunctionContractChange {
    /// The declaration in the revised graph.
    pub target: SourceDeclRef,
    /// Unedited modules binding this declaration into their body environments.
    pub readers: Vec<FileId>,
}

impl SourceDeclRef {
    /// Returns the local function handle for a function target, otherwise `None`.
    pub fn function(&self) -> Option<FunctionId> {
        match self.item {
            SourceItem::Function(id) => Some(id),
            _ => None,
        }
    }
}

/// Identity of a container whose members are looked up in the shared namespace catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NamespaceId {
    /// A source module's scope, qualified by its complete source unit.
    Module(SourceUnit),
    /// Associated members of a canonical source declaration, such as enum variants.
    Associated(SourceDeclRef),
    /// A package/module prefix synthesized from installed inputs, without a source body.
    InstalledPrefix(InstalledPrefixId),
}

/// Catalog-local key for a source-less prefix. The anchor contributes the
/// prefix but does not grant access to it. Resolve the key through the catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct InstalledPrefixId {
    anchor: SourceUnit,
    depth: u8,
}

/// Canonical lookup destination, without aliases, provenance or embedded member tables.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResolvedTarget {
    /// A namespace that lookup can enter for the next path component.
    Namespace(NamespaceId),
    /// A declaration in its primary namespace.
    Source(SourceDeclRef),
    /// Value binding of a unit-like Script struct, sharing its Type declaration.
    UnitConstructor(SourceDeclRef),
}

impl ResolvedTarget {
    /// The binding category of this canonical declaration or namespace.
    pub fn namespace(&self) -> NameNamespace {
        match self {
            Self::Namespace(_) => NameNamespace::Type,
            Self::Source(source) => source.item.namespace(),
            Self::UnitConstructor(_) => NameNamespace::Value,
        }
    }

    /// Whether this Value can displace a provisional name in a pattern.
    pub fn is_pattern_constructor(&self) -> bool {
        match self {
            Self::UnitConstructor(_) => true,
            Self::Source(source) => matches!(source.item, SourceItem::Variant(_)),
            Self::Namespace(_) => false,
        }
    }

    /// Shared declaration for ownership and navigation, not role-sensitive lookup.
    pub fn source(&self) -> Option<&SourceDeclRef> {
        match self {
            Self::Source(source) | Self::UnitConstructor(source) => Some(source),
            Self::Namespace(_) => None,
        }
    }
}

/// Identity of a real flattened use leaf in its owning source unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DirectiveId {
    /// Lowering that contains the original use syntax.
    pub unit: SourceUnit,
    /// Zero-based slot in the lowering's `Module.imports` vector.
    pub slot: u32,
}

/// A single validated binding name, never a `::`-qualified path.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LocalName(Arc<str>);

impl LocalName {
    /// Accepts a nonempty identifier-like spelling; rejects path separators and invalid characters.
    pub(crate) fn new(name: &str) -> Option<Self> {
        Self::valid(name).then(|| Self(name.into()))
    }

    fn valid(name: &str) -> bool {
        let mut chars = name.chars();
        chars
            .next()
            .is_some_and(|first| first == '_' || first.is_alphabetic())
            && chars.all(|c| c == '_' || c.is_alphanumeric())
    }

    /// Borrows the unqualified binding spelling.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Borrow<str> for LocalName {
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

/// Whether a use leaf binds one name or expands a namespace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportKind {
    /// One named target; the default local spelling comes from the path terminal.
    Named {
        /// Only an explicit `as name`; absent for an unrenamed named import.
        alias: Option<LocalName>,
    },
    /// A `*` leaf; eligible members become separate binding candidates.
    Glob,
}

/// One syntax leaf resolves both categories, or one namespace for a glob.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectiveResolution {
    Named(PerNamespace<LookupOutcome>),
    Glob(LookupOutcome),
}

impl DirectiveResolution {
    /// All canonical targets, including both results of a dual-category import.
    pub fn targets(&self) -> impl Iterator<Item = &ResolvedTarget> {
        let outcomes = match self {
            Self::Named(outcomes) => [Some(&outcomes.types), Some(&outcomes.values)],
            Self::Glob(outcome) => [Some(outcome), None],
        };
        outcomes
            .into_iter()
            .flatten()
            .filter_map(LookupOutcome::target)
    }

    /// Returns `None` for two resolved roles, even when they share a declaration.
    pub fn target(&self) -> Option<&ResolvedTarget> {
        let mut targets = self.targets();
        let first = targets.next()?;
        targets.next().is_none().then_some(first)
    }
}

/// One import leaf with its resolution, optional source sites and direct dependencies.
///
/// The builder recreates these facts during each fixed-point pass. A named directive
/// can create one binding per category; a glob creates multiple candidates. Descending
/// `m::nested::value` does not create directives for `nested` or `value`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportDirective {
    /// Source-unit/leaf identity used by binding provenance.
    pub id: DirectiveId,
    /// Shared written segments before normalization, excluding aliases/glob stars.
    /// Relative roots and package aliases retain their original spelling.
    pub path: Arc<ImportPath>,
    /// Named leaf with optional explicit alias, or glob.
    pub kind: ImportKind,
    /// Physical source site of this leaf, absent for a source-less re-export.
    pub span: Option<FileSpan>,
    /// Physical root use-tree site shared by its written leaves, if present.
    pub root_span: Option<FileSpan>,
    /// Visibility assigned to bindings created by this use.
    pub visibility: Visibility,
    /// Last pass's canonical result; publication has no pending directives.
    pub resolution: DirectiveResolution,
    /// Syntactic facade/module edges and resolved-target dependencies, including unresolved path prefixes.
    pub direct_dependencies: BTreeSet<ModuleIdentity>,
}

/// Why a candidate exists; distinct from the declaration it ultimately targets.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum BindingOrigin {
    /// A declaration introduced directly into its module scope.
    Declaration(SourceDeclRef),
    /// A child-module header in a parent source unit.
    ModuleDeclaration {
        /// Unit containing the header.
        unit: SourceUnit,
        /// Parent-local header slot, not the target namespace identity.
        module: ModuleId,
    },
    /// A named import leaf, including a source-less structured re-export.
    NamedImport(DirectiveId),
    /// A real glob use leaf that contributed this member.
    GlobImport(DirectiveId),
    /// An implicit package binding.
    Package(PackageId),
    /// An implicit binding contributed by a prelude namespace.
    Prelude(NamespaceId),
}

/// One possible binding, retaining visibility and provenance even before a target is resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingCandidate {
    /// Canonical destination or an explicit pending/failed binding outcome.
    pub resolution: LookupOutcome,
    /// One acyclic derivation of directive/category keys; origins retain all equal targets.
    pub(crate) support: HashSet<(DirectiveId, NameNamespace)>,
    /// Declaration/import/implicit input that introduced the binding.
    pub origin: BindingOrigin,
    /// Module whose access boundary applies to this binding.
    pub owner: SourceUnit,
    /// Visibility checked against the lookup importer.
    pub visibility: Visibility,
    /// Physical declaration/use site when available; implicit bindings may have none.
    pub location: Option<FileSpan>,
}

/// All candidates for one local spelling, separated by precedence.
///
/// Selection uses nonempty `strong`, then `globs`, then `implicit`. An unresolved
/// strong import still hides weaker bindings. Multiple strong entries conflict even
/// if they target the same declaration; equal glob targets retain all their origins.
/// Each Type/Value slot owns an independent set of these tiers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NameEntry {
    /// Declarations, module headers and explicit named imports.
    pub strong: Vec<BindingCandidate>,
    /// Candidates contributed by glob imports.
    pub globs: Vec<BindingCandidate>,
    /// Lowest-priority package and prelude bindings.
    pub implicit: Vec<BindingCandidate>,
}

/// Immutable import results for one source unit, shared by declaration/body resolution.
///
/// `scope` is the same `Arc<NameTable>` used by this module's catalog namespace;
/// the catalog owns unfiltered candidates, with visibility evaluated at lookup.
/// Dependencies describe analysis/program relationships, not function-call edges.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModuleImportFacts {
    /// Names consulted during resolution, including absent members. A whole
    /// namespace read also observes declarations which do not exist yet.
    pub(crate) import_reads: Arc<catalog::Reads>,
    /// Qualified uses and implicit types affect participation only. They cannot
    /// contribute new bindings to a downstream importer's scope.
    pub(crate) reference_reads: Arc<catalog::Reads>,
    /// One record per flattened use leaf, preserving source order.
    pub directives: Vec<ImportDirective>,
    /// Shared module-level binding table, including declarations and implicit bindings.
    pub scope: Arc<NameTable>,
    /// Canonical traits introduced by local declarations, imports or the prelude.
    pub(crate) method_traits: BTreeSet<DefinitionId>,
    /// Import/namespace conflicts and unresolved/inaccessible import diagnostics.
    pub diagnostics: Vec<Diagnostic>,
    /// Deduplicated module dependencies used for reachability and cache checks.
    pub dependencies: Arc<Vec<ModuleIdentity>>,
    pub(crate) participation_fingerprint: [u8; 32],
    // Ownership is shared, but only a selected Type path proves Type exposure.
    pub(crate) foreign_sources: HashMap<SourceDeclRef, PerNamespace<bool>>,
}

impl ModuleImportFacts {
    /// Foreign declarations selected by bindings, written paths or implicit range syntax.
    pub fn foreign_sources(&self) -> impl Iterator<Item = SourceDeclRef> + '_ {
        self.foreign_sources.keys().copied()
    }

    /// Span-free fingerprint of qualified references and implicit type participation.
    pub fn participation_fingerprint(&self) -> [u8; 32] {
        self.participation_fingerprint
    }

    /// Whether a canonical trait is in scope for method lookup.
    pub fn includes_method_trait(&self, trait_id: &DefinitionId) -> bool {
        self.method_traits.contains(trait_id)
    }
}

/// A logical module graph node pointing to its source revision and import facts.
#[derive(Debug, Clone)]
pub struct ModuleNode {
    /// Source file ID selected for this logical module.
    pub file: FileId,
    /// Source revision used to build its import facts.
    pub revision: Revision,
    /// Shared per-source-unit scope, directives and dependencies.
    pub imports: Arc<ModuleImportFacts>,
}

impl ModuleNode {
    /// Borrows the direct edges of this graph node.
    pub fn dependencies(&self) -> &[ModuleIdentity] {
        &self.imports.dependencies
    }
}

/// Snapshot-owned import graph and immutable namespace catalog.
///
/// ```text
/// ModuleGraph
/// `-- catalog: Arc<NamespaceCatalog>
///     +-- readers: reverse addresses, lookups and participation for unique owners
///     +-- modules: ModuleIdentity -> source units in file order
///     +-- nodes: SourceUnit -> ModuleNode -> Arc<ModuleImportFacts>
///     `-- namespaces: NamespaceId -> NamespaceTable -> Arc<NameTable>
///                                                    ^ same Arc as facts.scope
/// ```
///
/// The catalog has no back-reference to the graph or lowered modules. Duplicate
/// logical identities retain separate source facts and produce diagnostics; they
/// are not silently merged. The graph is an analysis input set, not a Rust crate.
#[derive(Debug, Clone, Default)]
pub struct ModuleGraph {
    /// Shared canonical namespace tables used by all lookup consumers.
    pub catalog: Arc<catalog::NamespaceCatalog>,
    #[cfg(test)]
    pub(crate) work: solver::SolverWork,
}

/// Failure to collect an admissible reachable module set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModuleOrderError {
    /// The root or a dependency has no graph node.
    Missing(ModuleIdentity),
    /// A reachable module has import diagnostics.
    InvalidImports(ModuleIdentity),
    /// Cooperative cancellation interrupted traversal.
    Cancelled,
}

#[cfg(test)]
mod tests;
