//! Canonical lexical bindings and node-keyed facts, separate from checked type/call facts.

use crate::{resolver::resolved::body::NameProjection, semantic::body_slots::BodyNode};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_hir::{
    collections::{HashMap, HashSet},
    hir::{
        ids::{
            BodyOwner, ConstId, EnumId, ExprId, FunctionId, LocalId, LoweringId, ModuleId,
            NativeTypeId, ParamId, PatternId, PlaceId, StaticId, StructId, TraitId, TypeAliasId,
        },
        item::{Item, Module},
        nodes::HirNodes,
        path::PathNames,
        pattern::PatternKind,
        writeability::Writeability,
    },
    imports::{
        ModuleImportFacts, NamespaceId, ResolvedTarget, SourceDeclRef, SourceItem, SourceUnit,
        bindings::PerNamespace,
        catalog::NamespaceCatalog,
        declared::SourceKey,
        scope::{DeclarationNames, NameTable},
    },
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::names::NameNamespace;
use smallvec::SmallVec;
use std::sync::Arc;

type LookupUses<K, I = BodyOwner> = HashMap<K, SmallVec<[I; 1]>>;

#[derive(Clone, Copy)]
pub(crate) enum Lookup {
    Root,
    Member,
}

pub(crate) mod body;
use body::BodyNameFacts;

/// One canonical lexical declaration in the matching lowering, including unused binders.
#[derive(Debug, Clone)]
pub struct Binding {
    /// Unqualified local spelling.
    pub name: String,
    /// Parameter, automatic local, named function or static selected by lexical resolution.
    pub resolved: ResolvedName,
    /// Semantic body containing the declaration (not the body of a named local function).
    pub owner: BodyOwner,
    /// Declared rebinding policy; function names and pattern/closure parameters are immutable.
    pub writeability: Writeability,
}

/// A bound local, qualified declaration, namespace or installed/builtin target.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ResolvedName {
    /// A local transparent type alias declaration.
    TypeAlias(TypeAliasId),
    /// A local native-backed type declaration.
    NativeType(NativeTypeId),
    /// Semantic identity of an imported declaration or enum variant.
    Definition(DefinitionId),
    /// The Value role of a local or imported unit-like Script struct.
    UnitConstructor(DefinitionId),
    /// A member container identified through the namespace catalog.
    Namespace(NamespaceId),
    /// A local function slot.
    Function(FunctionId),
    /// A local constant slot.
    Const(ConstId),
    /// A module or function static slot, never a closure capture.
    Static(StaticId),
    /// A parameter in the current body's function.
    Param(ParamId),
    /// A local binding in the current body.
    Local(LocalId),
    /// A parent-local child module header.
    Module(ModuleId),

    /// A local struct declaration.
    Struct(StructId),
    /// A local enum declaration.
    Enum(EnumId),
    /// A local trait declaration.
    Trait(TraitId),
}

impl ResolvedName {
    pub(crate) fn is_variant(&self) -> bool {
        matches!(self, Self::Definition(id) if id.kind() == Some(DefinitionKind::Variant))
    }

    pub(super) fn pattern_constructor_id(&self) -> Option<&DefinitionId> {
        match self {
            Self::UnitConstructor(id) => Some(id),
            Self::Definition(id) if self.is_variant() => Some(id),
            _ => None,
        }
    }
}

impl ResolvedName {
    /// Converts an authored item to a local name. The caller verifies the owning source unit.
    pub fn from_source_item(item: SourceItem) -> Option<Self> {
        Some(match item {
            SourceItem::Function(id) => Self::Function(id),
            SourceItem::Const(id) => Self::Const(id),
            SourceItem::Static(id) => Self::Static(id),
            SourceItem::TypeAlias(id) => Self::TypeAlias(id),
            SourceItem::Struct(id) => Self::Struct(id),
            SourceItem::Enum(id) => Self::Enum(id),
            SourceItem::NativeType(id) => Self::NativeType(id),
            SourceItem::Trait(id) => Self::Trait(id),
            SourceItem::Variant(_) => return None,
        })
    }

    pub(crate) fn source_key(&self) -> Option<SourceKey> {
        let item = match *self {
            Self::Function(id) => SourceItem::Function(id),
            Self::Const(id) => SourceItem::Const(id),
            Self::Static(id) => SourceItem::Static(id),
            Self::TypeAlias(id) => SourceItem::TypeAlias(id),
            Self::Struct(id) => SourceItem::Struct(id),
            Self::Enum(id) => SourceItem::Enum(id),
            Self::NativeType(id) => SourceItem::NativeType(id),
            Self::Trait(id) => SourceItem::Trait(id),
            Self::Module(id) => return Some(SourceKey::Module(id)),
            _ => return None,
        };
        Some(item.into())
    }
}

/// Projects an already-selected graph target for body checking or navigation.
/// Foreign declarations use their canonical identity, never a slot from another lowering.
pub fn project_name(
    catalog: &NamespaceCatalog,
    target: &ResolvedTarget,
    importer: Option<&SourceUnit>,
) -> Option<ResolvedName> {
    match target {
        ResolvedTarget::Namespace(id) => {
            catalog.module_for_namespace(id)?;
            Some(ResolvedName::Namespace(*id))
        }
        ResolvedTarget::UnitConstructor(source) => Some(ResolvedName::UnitConstructor(
            catalog.source_definition(source)?.clone(),
        )),
        ResolvedTarget::Source(source) => {
            let id = catalog.source_definition(source)?;
            if importer == Some(&source.unit)
                && let Some(local) = ResolvedName::from_source_item(source.item)
            {
                return Some(local);
            }
            Some(ResolvedName::Definition(id.clone()))
        }
    }
}

/// A resolved owner plus member spelling that requires semantic member selection.
#[derive(Debug, Clone)]
pub struct QualifiedMember {
    /// Resolved declaration/type owner, before selecting the member.
    pub owner: ResolvedName,
    /// Member spelling, checked against the owner later.
    pub name: String,
}

/// Body resolution facts keyed by the matching lowering's node IDs.
///
/// The internal `resolve_bodies` pass fills these maps and the binding directory.
/// The module table/catalog are shared; local declarations do not mutate module
/// bindings. For `val y = x + 1; y`, the first name resolves to a parameter and the
/// tail name to the binding's `LocalId`. `y` becomes visible after its initializer.
///
/// | Storage | Key -> value | Absence |
/// | --- | --- | --- |
/// | `exprs` / `places` | expression/place ID -> `ResolvedName` | No recorded binding; literals and unresolved names need not have entries. |
/// | `qualified_members` | expression ID -> owner + member spelling | Not a deferred qualified member. |
/// | `pattern_constructors` | pattern ID -> selected constructor | A bare name may instead be a binding. |
/// | `closure_captures` | closure expression ID -> captured bindings | Getter returns an empty slice. |
///
/// Resolution does not select a checked call signature. Call targets, substitutions
/// and expression types belong to [`crate::typeck::table::TypeTable`].
#[derive(Debug, Clone)]
pub struct ResolvedNames {
    /// Shared directives, dependencies and scope facts for this source unit.
    pub imports: Arc<ModuleImportFacts>,
    /// Shared immutable namespace catalog for qualified lookup.
    pub catalog: Arc<NamespaceCatalog>,
    /// The module's shared name table; separate from body lexical scopes.
    pub items: Arc<NameTable>,
    pub(crate) lexical: LexicalNames,
}

/// Portable lexical facts for one retained lowering. Keep the namespace catalog,
/// imports and source-unit table on the consuming view only.
#[derive(Debug, Clone)]
pub(crate) struct LexicalNames {
    /// Qualified lexical identity -> authoritative binding metadata; no cursor history.
    bindings: Arc<HashMap<ResolvedName, Binding>>,
    arena: LoweringId,
    bodies: Arc<HashMap<BodyOwner, Arc<BodyNameFacts>>>,
    /// Includes failed lookups, e.g. a pattern name which could become a
    /// variant. A later addition can change what such a name denotes.
    lookups: Arc<PerNamespace<LookupUses<String>>>,
    members: Arc<PerNamespace<LookupUses<String>>>,
    // Keep the site so update selection can exclude checked inherent calls.
    methods: Arc<LookupUses<String, ExprId>>,
    constants: Arc<HashMap<ModuleIdentity, LookupUses<DefinitionId>>>,
    qualified_members: HashMap<ExprId, QualifiedMember>,
    /// Only misspelled identifiers need a snapshot of the best in-scope alternative.
    pub(crate) spellings: HashMap<ExprId, String>,
    pub(crate) struct_patterns: HashSet<PatternId>,
    pub(crate) pattern_constructors: HashMap<PatternId, ResolvedName>,
    pub(super) binding_conflicts: HashMap<BodyOwner, Vec<(ResolvedName, DefinitionId)>>,
}

impl ResolvedNames {
    /// Select the module-local constant named by a range pattern endpoint.
    /// An identically named parameter or local does not affect this lookup.
    /// Checking the constant's scalar value belongs to type checking.
    pub fn pattern_bound_const(&self, path: PathNames<'_>) -> Option<ConstId> {
        let target = self
            .items
            .lookup(path.single_name()?, NameNamespace::Value)?
            .target()?;
        match project_name(&self.catalog, &target, self.items.source_unit())? {
            ResolvedName::Const(id) => Some(id),
            _ => None,
        }
    }

    /// Classifies pattern structure using resolved bare-name variants; requires the matching body arena and is not full type validation.
    pub fn pattern_is_irrefutable(&self, body: &HirNodes, id: PatternId) -> bool {
        match body.pattern(id).kind {
            PatternKind::Wildcard => true,
            PatternKind::Name { .. } => !self
                .pattern_constructor(id)
                .is_some_and(ResolvedName::is_variant),
            PatternKind::EnumVariant { fields, .. } if fields.is_bare() => {
                matches!(
                    self.pattern_constructor(id),
                    Some(ResolvedName::UnitConstructor(_))
                )
            }
            PatternKind::Tuple(elements) => elements
                .elements
                .iter()
                .all(|element| self.pattern_is_irrefutable(body, element)),
            PatternKind::Struct { fields, .. } => {
                self.lexical.struct_patterns.contains(&id)
                    && fields
                        .iter()
                        .all(|field| self.pattern_is_irrefutable(body, field.pattern))
            }
            PatternKind::Or(alternatives) => alternatives
                .iter()
                .any(|alternative| self.pattern_is_irrefutable(body, alternative)),
            PatternKind::Missing
            | PatternKind::Range { .. }
            | PatternKind::Literal(_)
            | PatternKind::EnumVariant { .. } => false,
        }
    }

    pub(crate) fn new(
        items: Arc<NameTable>,
        imports: Arc<ModuleImportFacts>,
        catalog: Arc<NamespaceCatalog>,
        arena: LoweringId,
    ) -> Self {
        Self {
            imports,
            catalog,
            items,
            lexical: LexicalNames {
                bindings: Arc::default(),
                arena,
                bodies: Arc::default(),
                lookups: Arc::default(),
                members: Arc::default(),
                methods: Arc::default(),
                constants: Arc::default(),
                qualified_members: HashMap::default(),
                spellings: HashMap::default(),
                struct_patterns: HashSet::default(),
                pattern_constructors: HashMap::default(),
                binding_conflicts: HashMap::default(),
            },
        }
    }

    pub(crate) fn has_binding_conflicts(&self, owner: BodyOwner) -> bool {
        self.lexical.binding_conflicts.contains_key(&owner)
    }

    pub(crate) fn binding_conflicts(
        &self,
        module: &Module,
        owner: BodyOwner,
    ) -> impl Iterator<Item = Diagnostic> {
        self.lexical
            .binding_conflicts
            .get(&owner)
            .into_iter()
            .flatten()
            .map(|(binding, constructor)| {
                let span = match *binding {
                    ResolvedName::Param(id) => module.parameter_site(id).name_or_full(),
                    ResolvedName::Local(id) => module.local_span(id),
                    ResolvedName::Function(id) => {
                        module.item_site(Item::Function(id)).name_or_full()
                    }
                    ResolvedName::Static(id) => module.item_site(Item::Static(id)).name_or_full(),
                    _ => unreachable!("only explicit lexical declarations can hide constructors"),
                };
                Diagnostic::error(DiagnosticKind::DuplicateDeclaration {
                    name: self.lexical.bindings[binding].name.clone(),
                })
                .with_span(span)
                .with_member(constructor.clone())
            })
    }

    pub(crate) fn record_lookup(
        &mut self,
        owner: BodyOwner,
        name: &str,
        kind: Lookup,
        ns: NameNamespace,
    ) {
        let index = &mut Arc::make_mut(match kind {
            Lookup::Root => &mut self.lexical.lookups,
            Lookup::Member => &mut self.lexical.members,
        })[ns];
        let users = match index.get_mut(name) {
            Some(users) => users,
            None => index.entry(name.into()).or_default(),
        };
        if users.last() != Some(&owner) {
            users.push(owner);
        }
    }

    pub(crate) fn root_users(&self, name: &str, ns: NameNamespace) -> &[BodyOwner] {
        self.lexical.lookups[ns]
            .get(name)
            .map_or(&[], |users| users.as_slice())
    }

    pub(crate) fn member_users(&self, ns: NameNamespace) -> &LookupUses<String> {
        &self.lexical.members[ns]
    }

    pub(crate) fn has_method_calls(&self) -> bool {
        !self.lexical.methods.is_empty()
    }

    pub(crate) fn may_use_method_scope(&self, callee: ExprId) -> bool {
        // A contextual Factory::make() already names the trait. Self and
        // applied receiver types can defer owner resolution to type checking.
        match self.qualified_member(callee).map(|member| &member.owner) {
            Some(ResolvedName::Trait(_)) => false,
            Some(ResolvedName::Definition(id)) => id.kind() != Some(DefinitionKind::Trait),
            Some(_) => true,
            None => self.expr_resolution(callee).is_none(),
        }
    }

    pub(crate) fn record_method_call(&mut self, call: ExprId, name: &str) {
        let methods = Arc::make_mut(&mut self.lexical.methods);
        match methods.get_mut(name) {
            Some(calls) => calls.push(call),
            None => methods.entry(name.into()).or_default().push(call),
        }
    }

    pub(crate) fn method_calls(&self, name: &str) -> &[ExprId] {
        self.lexical
            .methods
            .get(name)
            .map_or(&[], |calls| calls.as_slice())
    }

    /// Resolved value reads, including qualified targets reached through aliases.
    pub(crate) fn body_definitions(&self, owner: BodyOwner) -> impl Iterator<Item = &DefinitionId> {
        self.lexical
            .bodies
            .get(&owner)
            .into_iter()
            .flat_map(|body| body.definitions())
    }

    pub(crate) fn constant_users(&self) -> &HashMap<ModuleIdentity, LookupUses<DefinitionId>> {
        &self.lexical.constants
    }

    pub(crate) fn insert_expr(&mut self, id: ExprId, resolved: ResolvedName) {
        let constant = match &resolved {
            ResolvedName::Definition(key) if key.kind() == Some(DefinitionKind::Const) => Some(key),
            ResolvedName::Const(local) => self.items.source_unit().and_then(|unit| {
                self.catalog.source_definition(&SourceDeclRef {
                    unit: *unit,
                    item: SourceItem::Const(*local),
                })
            }),
            _ => None,
        };
        if let Some(key) = constant {
            let users = Arc::make_mut(&mut self.lexical.constants)
                .entry(key.module().clone())
                .or_default()
                .entry(key.clone())
                .or_default();
            let owner = id.body().expect("expression body");
            if users.last() != Some(&owner) {
                users.push(owner);
            }
        }
        let (facts, projection) = self.write_body(id);
        facts.insert_expr(id, resolved, projection);
    }

    pub(crate) fn insert_qualified_member(&mut self, id: ExprId, member: QualifiedMember) {
        self.lexical.qualified_members.insert(id, member);
    }

    /// Borrows a deferred qualified-member selection, or `None` for other expressions.
    pub fn qualified_member(&self, id: ExprId) -> Option<&QualifiedMember> {
        self.lexical.qualified_members.get(&id)
    }

    pub(crate) fn insert_place(&mut self, id: PlaceId, resolved: ResolvedName) {
        let (facts, projection) = self.write_body(id);
        facts.insert_place(id, resolved, projection);
    }

    /// Returns the recorded expression binding, or `None` when no binding was recorded.
    pub fn expr_resolution(&self, id: ExprId) -> Option<ResolvedName> {
        self.read_body(id)?.expr_resolution(id, self.projection())
    }

    /// Selected variant or unit struct before payload checking. A bare name
    /// without a constructor selection introduces a local instead.
    pub fn pattern_constructor(&self, id: PatternId) -> Option<&ResolvedName> {
        self.lexical.pattern_constructors.get(&id)
    }

    /// Returns the recorded place-root binding, or `None` when no binding was recorded.
    pub fn place_resolution(&self, id: PlaceId) -> Option<ResolvedName> {
        self.read_body(id)?.place_resolution(id, self.projection())
    }

    /// Projects captured bindings in their recorded order into the matching lowering.
    pub fn closure_captures(&self, id: ExprId) -> Vec<ResolvedName> {
        self.read_body(id).map_or_else(Vec::new, |facts| {
            facts.closure_captures(id, self.projection())
        })
    }

    pub(crate) fn insert_closure_captures(&mut self, id: ExprId, captures: Vec<ResolvedName>) {
        let (facts, projection) = self.write_body(id);
        facts.insert_captures(id, captures, projection);
    }

    fn projection(&self) -> NameProjection<'_> {
        NameProjection::new(&self.catalog, self.items.source_unit())
    }

    /// Lexical slots remain in the same lowering. Resolve again if a deferred
    /// member still names a namespace of the old catalog.
    pub(crate) fn detached(&self) -> Option<&LexicalNames> {
        (!self
            .lexical
            .qualified_members
            .values()
            .any(|item| matches!(item.owner, ResolvedName::Namespace(_))))
        .then_some(&self.lexical)
    }

    pub(crate) fn rebind(&self, names: &DeclarationNames) -> Option<Self> {
        Some(self.detached()?.bind(names))
    }

    pub(crate) fn same_bindings(&self, owner: BodyOwner, other: &Self, prior: BodyOwner) -> bool {
        self.lexical.bodies.get(&owner) == other.lexical.bodies.get(&prior)
    }

    fn read_body(&self, id: impl BodyNode) -> Option<&BodyNameFacts> {
        (self.lexical.arena == id.arena()).then_some(())?;
        self.lexical.bodies.get(&id.body()?).map(Arc::as_ref)
    }

    fn write_body(&mut self, id: impl BodyNode) -> (&mut BodyNameFacts, NameProjection<'_>) {
        assert_eq!(self.lexical.arena, id.arena());
        let owner = id
            .body()
            .expect("lexical facts belong to an executable body");
        let facts = Arc::make_mut(
            Arc::make_mut(&mut self.lexical.bodies)
                .entry(owner)
                .or_default(),
        );
        (
            facts,
            NameProjection::new(&self.catalog, self.items.source_unit()),
        )
    }

    /// Borrows canonical metadata without spelling lookup or a visibility index.
    /// Qualified local/parameter handles reject foreign/stale lowerings. Like other
    /// declaration reads, plain named-function slots require the matching module.
    pub fn binding(&self, resolved: &ResolvedName) -> Option<&Binding> {
        self.lexical.bindings.get(resolved)
    }

    /// Enumerates all lexical declarations, including unused and shadowed bindings.
    /// Order is unspecified; named local functions retain their declaring body owner.
    pub fn bindings(&self) -> impl Iterator<Item = &Binding> {
        self.lexical.bindings.values()
    }

    pub(crate) fn insert_binding(&mut self, binding: Binding) {
        Arc::make_mut(&mut self.lexical.bindings)
            .entry(binding.resolved.clone())
            .or_insert(binding);
    }
}

impl LexicalNames {
    pub(crate) fn bind(&self, names: &DeclarationNames) -> ResolvedNames {
        ResolvedNames {
            items: names.items.clone(),
            imports: names.imports.clone(),
            catalog: names.catalog.clone(),
            lexical: self.clone(),
        }
    }
}
