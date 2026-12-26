//! Checked nominal contracts shared by local and imported member access.

use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_types::{
    language::{Protocol, role::LangRole},
    ty::{NominalTy, Ty},
    variant::VariantShape,
    visibility::Visibility,
};

use crate::{
    AnalysisResult,
    aggregates::{
        candidates::{CandidateBuilder, CandidateIndexes, CandidateReads},
        implementations::ImplementationSignature,
        reachability::{
            ActiveModuleFilter, GraphId, ModuleIdx, ReachabilityOracle, VisibilitySpec,
        },
        traits::TraitSignature,
    },
    db::signatures::SignedModule,
    declarations::{Declaration, DeclarationId, Declarations},
    language::{items::shapes, semantics as builtin_traits},
    resolver::resolved::ResolvedName,
    semantic::signatures::TypedFunction,
    typeck::{GenericBounds, ModuleSignatures, constraints},
    types::NamedGenericParam,
};
use kagari_hir::{
    hir::{
        item::{Item, adt::Field},
        writeability::Writeability,
    },
    imports::{ModuleGraph, SourceDeclRef, SourceItem, SourceUnit},
    lower::LoweredModule,
};
use kagari_source::diagnostic::Severity;
use rpds::VectorSync;
use std::{
    borrow::Borrow,
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashMap},
    fmt,
    num::NonZeroU32,
    sync::{Arc, LazyLock},
};

pub(crate) mod candidates;
mod convenience;
pub(crate) mod derived;
pub mod implementations;
mod interfaces;
mod native;
pub mod protocols;
mod reachability;
pub(crate) mod refinements;
mod relationships;
pub mod traits;

#[cfg(test)]
mod tests;

/// A canonical struct field contract used for local and imported member access.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldSignature {
    /// Canonical semantic definition identity used as the catalog key.
    pub id: DefinitionId,
    /// Canonical definition identity of the enclosing declaration.
    pub owner: DefinitionId,
    /// Zero-based member position within the enclosing declaration, not a byte offset.
    pub slot: usize,
    /// Member/type spelling for lookup and diagnostics; identity is stored separately.
    pub name: String,
    /// Declared access boundary checked when selecting this member.
    pub visibility: Visibility,
    /// Declared binding/field mutation policy.
    pub writeability: Writeability,
    /// Checked or recovered semantic value type.
    pub ty: Ty,
    /// Semantic identity and authoritative source navigation site.
    pub declaration: Declaration,
}

/// An inherent constant selected by its receiver pattern and impl requirements.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InherentConstSignature {
    /// Exact declaring lowering and initializer slot used to project the owner's checked value.
    pub(crate) source: SourceDeclRef,
    pub(crate) site: Declaration,
    pub(crate) owner: Ty,
    pub(crate) generic_params: Vec<NamedGenericParam>,
    pub(crate) bounds: GenericBounds,
    pub(crate) visibility: Visibility,
    pub(crate) ty: Ty,
}

/// A canonical inherent method, its receiver pattern and typed callable contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InherentMethodSignature {
    /// Qualified source declaration address of the method function.
    pub id: SourceDeclRef,
    /// Canonical method definition identity.
    pub declaration: DefinitionId,
    /// Original method declaration/navigation record.
    pub site: Declaration,
    /// Semantic receiver pattern to which this method belongs.
    pub owner: Ty,
    /// Declared access boundary checked when selecting this member.
    pub visibility: Visibility,
    /// Checked callable contract, including generic binders and implementation provenance.
    pub function: TypedFunction,
}

/// Shared nominal struct contract with typed field slots and generic requirements.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructSignature {
    /// All applications of a value declaration lack object identity.
    pub is_value: bool,
    /// Canonical semantic definition identity used as the catalog key.
    pub id: DefinitionId,
    /// Generic binders in declaration order, identified by owner and position.
    pub generic_params: Vec<NamedGenericParam>,
    /// Checked generic constraints used during application/implementation selection.
    pub bounds: GenericBounds,
    /// Semantic identity and authoritative source navigation site.
    pub declaration: Declaration,
    /// Fields in declaration slot order.
    pub fields: Vec<FieldSignature>,
}

/// Shared Native interface contract and optional static representation facts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeTypeSignature {
    /// Canonical semantic definition identity used as the catalog key.
    pub id: DefinitionId,
    /// Generic binders in declaration order, identified by owner and position.
    pub generic_params: Vec<NamedGenericParam>,
    /// Checked generic constraints used during application/implementation selection.
    pub bounds: GenericBounds,
    /// Semantic identity and authoritative source navigation site.
    pub declaration: Declaration,
    /// Whether this declaration denotes a Host identity.
    pub is_host: bool,
    /// Declared interface fields; these do not grant executable adapters.
    pub fields: Vec<FieldSignature>,
}

/// Canonical enum variant, payload types and logical variant slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariantSignature {
    pub shape: VariantShape,
    /// Canonical semantic definition identity used as the catalog key.
    pub id: DefinitionId,
    /// Canonical definition identity of the enclosing declaration.
    pub owner: DefinitionId,
    /// Zero-based member position within the enclosing declaration, not a byte offset.
    pub slot: usize,
    /// Member/type spelling for lookup and diagnostics; identity is stored separately.
    pub name: String,
    /// Payload semantic types in positional order.
    pub payload: Vec<Ty>,
    /// Semantic identity and authoritative source navigation site.
    pub declaration: Declaration,
}

impl VariantSignature {
    pub(crate) fn named_slots<'a>(
        &self,
        written: impl Iterator<Item = &'a str>,
        rest: bool,
    ) -> Result<Vec<usize>, String> {
        let labels = self
            .shape
            .labels()
            .ok_or("variant does not have named fields")?;
        let by_name: BTreeMap<_, _> = labels
            .iter()
            .enumerate()
            .map(|(slot, label)| (label.as_str(), slot))
            .collect();
        let mut seen = vec![false; labels.len()];
        let mut slots = Vec::new();
        for name in written {
            if name.is_empty() {
                return Err("missing field name".into());
            }
            let slot = *by_name
                .get(name)
                .ok_or_else(|| format!("unknown field `{name}`"))?;
            if seen[slot] {
                return Err(format!("duplicate field `{name}`"));
            }
            seen[slot] = true;
            slots.push(slot);
        }
        if !rest && let Some(slot) = seen.iter().position(|v| !v) {
            return Err(format!("missing field `{}`", labels[slot]));
        }
        Ok(slots)
    }
}

/// Shared nominal enum contract with typed payloads and generic requirements.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumSignature {
    /// Canonical semantic definition identity used as the catalog key.
    pub id: DefinitionId,
    /// Generic binders in declaration order, identified by owner and position.
    pub generic_params: Vec<NamedGenericParam>,
    /// Checked generic constraints used during application/implementation selection.
    pub bounds: GenericBounds,
    /// Semantic identity and authoritative source navigation site.
    pub declaration: Declaration,
    /// Variants in logical slot order.
    pub variants: Vec<VariantSignature>,
}

/// Type, member and trait implementation signatures across prepared modules.
///
/// Signature preparation collects declarations without walking function bodies. Module
/// views share the immutable workspace indexes and query only reachable modules.
/// Declaration visibility is checked at use; signatures may contain error types during recovery.
///
/// To resolve `point.y` by name, look in `Point`'s field list. Given the field ID instead,
/// [`Self::field`] uses a reverse index into that same list:
/// ```text
/// catalog.fields[y_id] = (point_id, 1)  →  catalog.structures[point_id].fields[1]
/// ```
#[derive(Clone)]
pub struct AggregateCatalog {
    indexes: Arc<CatalogIndexes>,
    reachability: Arc<ReachabilityOracle>,
    visibility: VisibilitySpec,
}

/// Pass-scoped queries over frozen signatures and one active visibility filter.
/// Each worker owns its filter and optional candidate reads. Returned
/// signatures borrow the shared catalog and may outlive this view.
pub struct CatalogView<'a> {
    indexes: &'a CatalogIndexes,
    filter: ActiveModuleFilter<'a>,
    pub(crate) reads: RefCell<Option<CandidateReads>>,
}

/// Mutable signature collection before the graph-bound catalog is frozen.
#[derive(Default)]
pub(crate) struct CatalogBuilder {
    language_items: BTreeMap<LangRole, DefinitionId>,
    modules: BTreeMap<ModuleIdentity, ModuleBuilder>,
    // Standalone recovery has no ModuleGraph to supply modules without contracts.
    module_ids: BTreeSet<ModuleIdentity>,
}

#[derive(Clone)]
struct CatalogIndexes {
    graph_id: GraphId,
    /// Language role → registered definition ID. Views still gate the declaration lookup.
    language_items: BTreeMap<LangRole, DefinitionId>,
    // Dense graph-ordinal directory; graph-only modules do not allocate maps.
    module_slots: Arc<[Option<NonZeroU32>]>,
    modules: VectorSync<(ModuleIdentity, ModuleIndexes)>,
    candidates: CandidateIndexes,
    // Only inferred open obligations have a member witness. Its definition
    // survives reanchoring and is consulted only on an unsuccessful proof.
    member_witnesses: Arc<HashMap<(DefinitionId, Ty, NominalTy), DefinitionId>>,
}

impl CatalogIndexes {
    fn module_entry(&self, ordinal: ModuleIdx) -> Option<&(ModuleIdentity, ModuleIndexes)> {
        let slot = self.module_slots[ordinal.offset()]?.get() as usize - 1;
        Some(&self.modules[slot])
    }
}

#[derive(Default)]
struct ModuleBuilder {
    indexes: ModuleIndexes,
    implementations: BTreeMap<DefinitionId, ImplementationSignature>,
    inherent_methods: BTreeMap<DefinitionId, InherentMethodSignature>,
    inherent_consts: BTreeMap<DefinitionId, InherentConstSignature>,
}

fn indexed_items<'a, T: 'a>(
    modules: impl Iterator<Item = (&'a ModuleIdentity, &'a ModuleIndexes)>,
    items: fn(&ModuleIndexes) -> &BTreeMap<DefinitionId, Arc<T>>,
) -> impl Iterator<Item = &'a T> {
    modules.flat_map(move |(_, module)| items(module).values().map(Arc::as_ref))
}

/// Indexes are partitioned by defining module, including inherent members whose
/// receiver may be declared elsewhere. Module order is also `DefinitionId` order.
/// Reverse lookups recheck the member ID: duplicate logical modules in recovery
/// can replace an owner and leave stale slots in its module's index.
#[derive(Clone, PartialEq, Eq, Default)]
struct ModuleIndexes {
    /// Trait impl ID → (trait constant ID → overriding initializer ID).
    implementation_constants: BTreeMap<DefinitionId, BTreeMap<DefinitionId, DefinitionId>>,
    /// Trait ID → trait signature, including its declared members and parent traits.
    traits: BTreeMap<DefinitionId, Arc<TraitSignature>>,

    /// Trait method ID → (trait ID, index in the trait's `methods` list).
    methods: BTreeMap<DefinitionId, (DefinitionId, usize)>,

    /// Native type ID → declared type signature and fields.
    native_types: BTreeMap<DefinitionId, Arc<NativeTypeSignature>>,
    /// Struct ID → struct signature with fields in declaration order.
    structures: BTreeMap<DefinitionId, Arc<StructSignature>>,
    /// Field ID → (struct or Native type ID, index in its `fields` list).
    fields: BTreeMap<DefinitionId, (DefinitionId, usize)>,
    /// Enum ID → enum signature with variants in declaration order.
    enumerations: BTreeMap<DefinitionId, Arc<EnumSignature>>,
    /// Variant ID → (enum ID, index in the enum's `variants` list).
    variants: BTreeMap<DefinitionId, (DefinitionId, usize)>,
}

static UNCANCELLED: LazyLock<CancellationToken> = LazyLock::new(CancellationToken::default);

impl Default for AggregateCatalog {
    fn default() -> Self {
        CatalogBuilder::default()
            .finish_standalone(&UNCANCELLED)
            .expect("uncancelled empty catalog")
    }
}

impl PartialEq for AggregateCatalog {
    fn eq(&self, other: &Self) -> bool {
        if Arc::ptr_eq(&self.indexes, &other.indexes) && self.visibility == other.visibility {
            return true;
        }
        if self.indexes.language_items != other.indexes.language_items {
            return false;
        }
        let left = self.scope_uncancelled();
        let right = other.scope_uncancelled();
        // Compare the actual identity sets, including reachable modules without
        // signatures. Graph IDs and the shape of nested specs are not observable.
        let same_selection = match (
            left.filter.restricted_modules(),
            right.filter.restricted_modules(),
        ) {
            (None, None) => true,
            (Some(left), Some(right)) => left.eq(right),
            _ => false,
        };
        same_selection
            && (Arc::ptr_eq(&self.indexes, &other.indexes)
                || (left.visible_modules().eq(right.visible_modules())
                    && left.implementations().eq(right.implementations())
                    && left.inherent_methods().eq(right.inherent_methods())
                    && left.inherent_consts().eq(right.inherent_consts())))
    }
}

impl Eq for AggregateCatalog {}

impl fmt::Debug for AggregateCatalog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AggregateCatalog")
            .field("visibility", &self.visibility)
            .finish_non_exhaustive()
    }
}

impl AggregateCatalog {
    /// Reuse graph ordinals and candidate buckets for unchanged declarations.
    /// Recreate only records pointing into the replacement lowering.
    pub(crate) fn rebind<'a>(
        &self,
        files: impl Iterator<Item = &'a SignedModule>,
        cancel: &CancellationToken,
    ) -> Result<Option<Self>, Cancelled> {
        let mut result = self.clone();
        for file in files {
            cancel.check()?;
            let identity = file.source().module_identity();
            let Some(ordinal) = self.reachability.ordinal(identity) else {
                return Ok(None);
            };
            let Some(slot) = self.indexes.module_slots[ordinal.offset()] else {
                continue;
            };
            let Some(unit) = file.declarations.source_unit(&file.lowered) else {
                return Ok(None);
            };
            let mut module = ModuleBuilder::default();
            module.add_signatures(
                &file.lowered,
                unit,
                &file.declarations,
                file.signatures().facts(),
                cancel,
            )?;
            let indexes = Arc::make_mut(&mut result.indexes);
            let Some(updated) = indexes.candidates.rebind(ordinal, module, cancel)? else {
                return Ok(None);
            };
            indexes.modules[slot.get() as usize - 1].1 = updated;
        }
        Ok(Some(result))
    }

    /// Borrows the frozen catalog and acquires its membership filter for one pass.
    ///
    /// # Errors
    ///
    /// Returns `Cancelled` if the caller cancelled acquisition.
    pub fn scope(&self, cancel: &CancellationToken) -> Result<CatalogView<'_>, Cancelled> {
        assert_eq!(self.indexes.graph_id, self.reachability.graph_id());
        Ok(CatalogView {
            indexes: &self.indexes,
            filter: self.reachability.scope(&self.visibility, cancel)?,
            reads: RefCell::default(),
        })
    }

    /// Shares the frozen signatures and narrows visibility within their graph.
    pub(crate) fn for_module(
        &self,
        root: &ModuleIdentity,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        cancel.check()?;
        Ok(Self {
            indexes: self.indexes.clone(),
            reachability: self.reachability.clone(),
            visibility: self.reachability.for_module(&self.visibility, root),
        })
    }

    fn scope_uncancelled(&self) -> CatalogView<'_> {
        self.scope(&UNCANCELLED).expect("uncancelled catalog query")
    }

    /// Returns `(charged_cache_bytes, cached_scc_rows, completed_scc_row_builds)`
    /// for the shared oracle. Cache bytes exclude evicted rows still held by
    /// active scopes, transient rows, and cache index overhead. Build counts
    /// include completed uncached SCC rows, but not intersection results.
    #[cfg(test)]
    pub(crate) fn reachability_stats(&self) -> (usize, usize, usize) {
        self.reachability.cache_stats()
    }
}

impl<'a> CatalogView<'a> {
    fn module_indexes(&self, module: &ModuleIdentity) -> Option<&'a ModuleIndexes> {
        let ordinal = self.filter.visible_ordinal(module)?;
        self.indexes.module_entry(ordinal).map(|(_, module)| module)
    }

    fn visible_modules(&self) -> impl Iterator<Item = (&'a ModuleIdentity, &'a ModuleIndexes)> {
        Self::modules_with(self.indexes, &self.filter)
    }

    fn into_visible_modules(self) -> impl Iterator<Item = (&'a ModuleIdentity, &'a ModuleIndexes)> {
        Self::modules_with(self.indexes, self.filter)
    }

    fn modules_with<F: Borrow<ActiveModuleFilter<'a>>>(
        indexes: &'a CatalogIndexes,
        filter: F,
    ) -> impl Iterator<Item = (&'a ModuleIdentity, &'a ModuleIndexes)> + use<'a, F> {
        let restricted = ActiveModuleFilter::restricted_ordinals(filter);
        let all = restricted.is_none().then(|| indexes.modules.iter());
        all.into_iter()
            .flatten()
            .chain(
                restricted
                    .into_iter()
                    .flatten()
                    .filter_map(move |ordinal| indexes.module_entry(ordinal)),
            )
            .map(|(id, module)| (id, module))
    }

    /// Returns the installed declaration for a supported language protocol, or `None` if its role/trait is absent.
    pub fn language_trait(&self, protocol: Protocol) -> Option<NominalTy> {
        let declaration = self.protocol(protocol)?.clone();
        Some(NominalTy {
            declaration,
            arguments: vec![],
            associated_types: BTreeMap::new(),
        })
    }

    pub(crate) fn protocol(&self, protocol: Protocol) -> Option<&'a DefinitionId> {
        self.indexes
            .language_items
            .get(&LangRole::from_protocol(protocol)?)
            .filter(|id| self.trait_(id).is_some())
    }

    pub(crate) fn associated_member(
        &self,
        owner: &DefinitionId,
        name: &str,
    ) -> Option<&'a DefinitionId> {
        self.trait_(owner)?
            .associated_types
            .keys()
            .find(|id| id.name() == Some(name) && id.occurrence() == Some(0))
    }

    /// Whether this module participates in the current root's checked scope.
    /// An unrestricted project catalog provides no evidence of participation.
    pub fn includes_module(&self, module: &ModuleIdentity) -> bool {
        // Unrestricted indexes are not a root's explicit definition scope.
        !self.filter.is_all() && self.filter.contains(module)
    }

    pub(crate) fn language_enum(&self, name: &DefinitionId) -> Option<&'a DefinitionId> {
        self.module_indexes(name.module())?
            .enumerations
            .get_key_value(name)
            .map(|(id, _)| id)
    }

    /// Checks whether intrinsic protocol rules apply under the supplied generic bounds.
    pub fn intrinsic_implementation(
        &self,
        interface: &NominalTy,
        ty: &Ty,
        bounds: &GenericBounds,
        cancel: &CancellationToken,
    ) -> bool {
        builtin_traits::intrinsic_applies(interface, ty, self, bounds, cancel)
    }
}

impl CatalogBuilder {
    pub(crate) fn add_module(
        &mut self,
        lowered: &LoweredModule,
        declarations: &Declarations,
        signatures: &AnalysisResult<ModuleSignatures>,
        has_header_errors: bool,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        cancel.check()?;
        let Some(unit) = declarations.source_unit(lowered) else {
            return Ok(());
        };
        let identity = lowered.source.module_identity();
        let module = self.modules.entry(identity.clone()).or_default();
        module.add_signatures(lowered, unit, declarations, signatures.facts(), cancel)?;
        // A canonical path alone is insufficient evidence for a generated method.
        for (&role, id) in declarations.language_items() {
            // Recovery can report a missing delimiter outside its item.
            // Reuse the same header boundary as signature reuse.
            if has_header_errors {
                break;
            }
            let Some(ResolvedName::Trait(item)) = declarations.definition_target(id) else {
                continue;
            };
            let span = lowered.module.item_site(Item::Trait(item)).full;
            if !signatures.diagnostics().iter().any(|d| {
                d.severity == Severity::Error
                    && d.span
                        .is_some_and(|range| span.start <= range.start && range.end <= span.end)
            }) && let Some(actual) = module.indexes.traits.get(id)
                && shapes::valid(actual, role.protocol())
            {
                self.language_items.insert(role, id.clone());
            }
        }
        if module.is_empty() {
            self.modules.remove(identity);
        }
        self.module_ids.insert(identity.clone());
        Ok(())
    }

    /// Freezes the indexes and binds visibility to the snapshot's import graph.
    pub(crate) fn finish(
        self,
        graph: &ModuleGraph,
        cancel: &CancellationToken,
    ) -> Result<AggregateCatalog, Cancelled> {
        let reachability = ReachabilityOracle::new(graph, cancel)?;
        self.freeze(reachability, cancel)
    }

    /// Freezes recovered or synthetic inputs without importing any other module.
    pub(crate) fn finish_standalone(
        self,
        cancel: &CancellationToken,
    ) -> Result<AggregateCatalog, Cancelled> {
        let reachability = ReachabilityOracle::standalone(&self.module_ids, cancel)?;
        self.freeze(reachability, cancel)
    }

    fn freeze(
        self,
        reachability: ReachabilityOracle,
        cancel: &CancellationToken,
    ) -> Result<AggregateCatalog, Cancelled> {
        let visibility = reachability.all();
        let mut candidates = CandidateBuilder::default();
        let mut module_slots = vec![None; reachability.module_count()];
        let mut modules = VectorSync::new_sync();
        for (id, module) in self.modules {
            cancel.check()?;
            let ordinal = reachability
                .ordinal(&id)
                .expect("catalog module belongs to its graph");
            let indexes = candidates.add_module(ordinal, module, cancel)?;
            modules.push_back_mut((id, indexes));
            let slot = u32::try_from(modules.len()).expect("module index exceeds u32");
            module_slots[ordinal.offset()] = NonZeroU32::new(slot);
        }
        let candidates = candidates.freeze(cancel)?;
        cancel.check()?;
        let indexes = CatalogIndexes {
            graph_id: reachability.graph_id(),
            language_items: self.language_items,
            module_slots: module_slots.into(),
            modules,
            candidates,
            member_witnesses: Arc::default(),
        };
        Ok(AggregateCatalog {
            indexes: Arc::new(indexes),
            reachability: Arc::new(reachability),
            visibility,
        })
    }
}

impl ModuleBuilder {
    fn is_empty(&self) -> bool {
        self.indexes.native_types.is_empty()
            && self.indexes.structures.is_empty()
            && self.indexes.enumerations.is_empty()
            && self.indexes.traits.is_empty()
            && self.implementations.is_empty()
            && self.inherent_consts.is_empty()
            && self.inherent_methods.is_empty()
    }

    fn add_signatures(
        &mut self,
        lowered: &LoweredModule,
        unit: SourceUnit,
        declarations: &Declarations,
        signatures: &ModuleSignatures,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        for item in &lowered.module.headers.native_types {
            cancel.check()?;
            let Some(declaration) = declarations.target(ResolvedName::NativeType(item.id)) else {
                continue;
            };
            let DeclarationId::Definition(id) = &declaration.id else {
                continue;
            };
            let fields =
                self.collect_fields(&item.fields, id.clone(), declarations, signatures, cancel)?;
            self.indexes.native_types.insert(
                id.clone(),
                Arc::new(NativeTypeSignature {
                    id: id.clone(),
                    generic_params: declarations.parameters_of(id),
                    bounds: signatures
                        .type_bounds(id)
                        .expect("checked native type constraints")
                        .clone(),
                    declaration: declaration.clone(),
                    is_host: item.is_host,
                    fields,
                }),
            );
        }
        for structure in &lowered.module.headers.structs {
            cancel.check()?;
            let Some(declaration) = declarations.target(ResolvedName::Struct(structure.id)) else {
                continue;
            };
            let DeclarationId::Definition(id) = &declaration.id else {
                continue;
            };
            let fields = self.collect_fields(
                &structure.fields,
                id.clone(),
                declarations,
                signatures,
                cancel,
            )?;
            self.indexes.structures.insert(
                id.clone(),
                Arc::new(StructSignature {
                    is_value: structure.is_value,
                    id: id.clone(),
                    generic_params: declarations.parameters_of(id),
                    bounds: signatures
                        .type_bounds(id)
                        .expect("checked type constraints")
                        .clone(),
                    declaration: declaration.clone(),
                    fields,
                }),
            );
        }
        for enumeration in &lowered.module.headers.enums {
            cancel.check()?;
            let declaration = declarations
                .target(ResolvedName::Enum(enumeration.id))
                .expect("lowered enum has a declaration");
            let DeclarationId::Definition(id) = &declaration.id else {
                unreachable!("enum has nominal identity");
            };
            let mut variants = Vec::new();
            for variant in &enumeration.variants {
                cancel.check()?;
                let declaration = declarations
                    .variant(variant.id)
                    .expect("variant declaration");
                let DeclarationId::Definition(variant_id) = &declaration.id else {
                    unreachable!("variant has nominal identity");
                };
                let mut payload = Vec::new();
                for ty in &variant.payload {
                    cancel.check()?;
                    payload.push(
                        signatures
                            .signature_facts()
                            .type_ref(*ty)
                            .expect("signature query visits every payload type")
                            .ty
                            .clone(),
                    );
                }
                self.indexes
                    .variants
                    .insert(variant_id.clone(), (id.clone(), variants.len()));
                variants.push(VariantSignature {
                    shape: variant.shape.clone(),
                    id: variant_id.clone(),
                    owner: id.clone(),
                    slot: variant.id.slot(),
                    name: variant.name.clone(),
                    payload,
                    declaration: declaration.clone(),
                });
            }
            let signature = EnumSignature {
                id: id.clone(),
                generic_params: declarations.parameters_of(id),
                bounds: signatures
                    .type_bounds(id)
                    .expect("checked type constraints")
                    .clone(),
                declaration: declaration.clone(),
                variants,
            };
            self.indexes
                .enumerations
                .insert(id.clone(), Arc::new(signature));
        }
        self.indexes
            .add_traits(lowered, declarations, signatures, cancel)?;
        self.add_implementations(declarations, signatures, cancel)?;
        for implementation in &lowered.module.headers.impls {
            let Some(owner) = declarations.impl_identity(implementation.id) else {
                continue;
            };
            let Some(contract) = self.implementations.get(owner) else {
                continue;
            };
            let constants = implementation
                .associated_consts
                .iter()
                .filter_map(|member| {
                    let initializer = member.initializer?;
                    Some((
                        declarations
                            .member(
                                &contract.trait_type.declaration,
                                DefinitionKind::Const,
                                &member.name,
                                0,
                            )?
                            .clone(),
                        declarations
                            .definition(ResolvedName::Const(initializer))?
                            .clone(),
                    ))
                })
                .collect();
            self.indexes
                .implementation_constants
                .insert(owner.clone(), constants);
        }
        for implementation in &lowered.module.headers.impls {
            cancel.check()?;
            if implementation.trait_ref.is_some() {
                continue;
            }
            let Some(owner) = implementation
                .for_type
                .and_then(|ty| signatures.signature_facts().type_ref(ty))
                .map(|resolved| resolved.ty.clone())
            else {
                continue;
            };
            for member in &implementation.associated_consts {
                cancel.check()?;
                let Some(id) = member.initializer else {
                    continue;
                };
                let Some(site) = declarations.target(ResolvedName::Const(id)) else {
                    continue;
                };
                let DeclarationId::Definition(ref key) = site.id else {
                    continue;
                };
                let Some(ty) = signatures.signature_facts().type_ref(member.ty) else {
                    continue;
                };
                self.inherent_consts.insert(
                    key.clone(),
                    InherentConstSignature {
                        source: SourceDeclRef {
                            unit,
                            item: SourceItem::Const(id),
                        },
                        site: site.clone(),
                        owner: owner.clone(),
                        ty: ty.ty.clone(),
                        generic_params: implementation
                            .generic_params
                            .iter()
                            .filter_map(|id| declarations.generic_type(*id))
                            .collect(),
                        bounds: constraints::implementation_bounds(
                            &lowered.module,
                            implementation,
                            declarations,
                            signatures.signature_facts(),
                        ),
                        visibility: lowered.module.constant(id).visibility,
                    },
                );
            }
            for method in &implementation.methods {
                cancel.check()?;
                let Some(function) = signatures
                    .functions()
                    .iter()
                    .find(|item| item.id == method.function)
                else {
                    continue;
                };
                let Some(declaration) =
                    declarations.definition(ResolvedName::Function(method.function))
                else {
                    continue;
                };
                let Some(lowered_function) = lowered
                    .module
                    .headers
                    .functions
                    .iter()
                    .find(|item| item.id == method.function)
                else {
                    continue;
                };
                let Some(site) = declarations.target(ResolvedName::Function(method.function))
                else {
                    continue;
                };
                self.inherent_methods.insert(
                    declaration.clone(),
                    InherentMethodSignature {
                        id: SourceDeclRef {
                            unit,
                            item: SourceItem::Function(method.function),
                        },
                        declaration: declaration.clone(),
                        site: site.clone(),
                        owner: owner.clone(),
                        visibility: lowered_function.visibility,
                        function: function.clone(),
                    },
                );
            }
        }
        Ok(())
    }

    fn collect_fields(
        &mut self,
        fields: &[Field],
        owner: DefinitionId,
        declarations: &Declarations,
        signatures: &ModuleSignatures,
        cancel: &CancellationToken,
    ) -> Result<Vec<FieldSignature>, Cancelled> {
        let mut result = Vec::new();
        for field in fields {
            cancel.check()?;
            let Some(declaration) = declarations.field(field.id) else {
                continue;
            };
            let DeclarationId::Definition(ref id) = declaration.id else {
                continue;
            };
            self.indexes
                .fields
                .insert(id.clone(), (owner.clone(), result.len()));
            result.push(FieldSignature {
                id: id.clone(),
                owner: owner.clone(),
                slot: field.id.slot(),
                name: field.name.clone(),
                visibility: field.visibility,
                writeability: field.writeability,
                ty: signatures
                    .signature_facts()
                    .field_type(field.id)
                    .unwrap_or(Ty::error()),
                declaration: declaration.clone(),
            });
        }
        Ok(result)
    }
}

impl<'a> CatalogView<'a> {
    /// Visits Native type interfaces, including declaration-only inputs.
    pub fn native_types(&self) -> impl Iterator<Item = &'a NativeTypeSignature> {
        self.visible_modules()
            .flat_map(|(_, module)| module.native_types.values().map(Arc::as_ref))
    }

    /// Visible Native contracts declared by one module, in definition order.
    pub(crate) fn native_types_in(
        &self,
        owner: &ModuleIdentity,
    ) -> impl Iterator<Item = &'a NativeTypeSignature> {
        self.module_indexes(owner)
            .into_iter()
            .flat_map(|index| index.native_types.values().map(Arc::as_ref))
    }

    /// Borrows a Native type contract by canonical definition identity.
    pub fn native_type(&self, id: &DefinitionId) -> Option<&'a NativeTypeSignature> {
        self.module_indexes(id.module())?
            .native_types
            .get(id)
            .map(Arc::as_ref)
    }

    /// Finds an implementation constant override, falling back to the trait member's default initializer.
    pub fn implementation_constant(
        &self,
        implementation: &DefinitionId,
        member: &DefinitionId,
    ) -> Option<&'a DefinitionId> {
        self.module_indexes(implementation.module())?
            .implementation_constants
            .get(implementation)
            .and_then(|members| members.get(member))
            .or_else(|| {
                self.implementation_signature(implementation)
                    .and_then(|implementation| self.trait_(&implementation.trait_type.declaration))
                    .and_then(|contract| contract.associated_consts.get(member))
                    .and_then(|member| member.initializer.as_ref())
            })
    }

    /// Visits enum contracts in definition-key order.
    pub fn enumerations(&self) -> impl Iterator<Item = &'a EnumSignature> {
        indexed_items(self.visible_modules(), |module| &module.enumerations)
    }

    /// Visits the visible enum contracts owned by one module in definition order.
    pub fn enumerations_in(
        &self,
        owner: &ModuleIdentity,
    ) -> impl Iterator<Item = &'a EnumSignature> {
        self.module_indexes(owner)
            .into_iter()
            .flat_map(|index| index.enumerations.values().map(Arc::as_ref))
    }

    /// Borrows an enum contract, or `None` if the definition is not in this catalog.
    pub fn enumeration(&self, id: &DefinitionId) -> Option<&'a EnumSignature> {
        self.module_indexes(id.module())?
            .enumerations
            .get(id)
            .map(Arc::as_ref)
    }

    /// Finds a canonical variant through its owner/slot reverse index.
    pub fn variant(&self, id: &DefinitionId) -> Option<&'a VariantSignature> {
        let (owner, slot) = self.module_indexes(id.module())?.variants.get(id)?;
        self.enumeration(owner)?
            .variants
            .get(*slot)
            .filter(|variant| &variant.id == id)
    }

    /// Visits struct contracts in definition-key order.
    pub fn structures(&self) -> impl Iterator<Item = &'a StructSignature> {
        indexed_items(self.visible_modules(), |module| &module.structures)
    }

    /// Visits the visible struct contracts owned by one module in definition order.
    pub fn structures_in(
        &self,
        owner: &ModuleIdentity,
    ) -> impl Iterator<Item = &'a StructSignature> {
        self.module_indexes(owner)
            .into_iter()
            .flat_map(|index| index.structures.values().map(Arc::as_ref))
    }

    /// Borrows a struct contract, or `None` if the definition is not in this catalog.
    pub fn structure(&self, id: &DefinitionId) -> Option<&'a StructSignature> {
        self.module_indexes(id.module())?
            .structures
            .get(id)
            .map(Arc::as_ref)
    }

    /// Finds a canonical field through its owner/slot reverse index.
    pub fn field(&self, id: &DefinitionId) -> Option<&'a FieldSignature> {
        let (owner, slot) = self.module_indexes(id.module())?.fields.get(id)?;
        let fields = if let Some(structure) = self.structure(owner) {
            &structure.fields
        } else {
            &self.native_type(owner)?.fields
        };
        fields.get(*slot).filter(|field| &field.id == id)
    }
}
