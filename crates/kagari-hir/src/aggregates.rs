//! Checked nominal contracts shared by local and imported member access.

use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};

use crate::{
    aggregates::{implementations::ImplementationSignature, traits::TraitSignature},
    declarations::{Declaration, DeclarationId, Declarations},
    hir::{item::adt::Field, writeability::Writeability},
    imports::{ModuleGraph, SourceDeclRef, SourceItem, SourceUnit},
    language::{items::derive_failure_origin, semantics as builtin_traits},
    lower::LoweredModule,
    resolver::resolved::ResolvedName,
    semantic::signatures::TypedFunction,
    typeck::{GenericBounds, ModuleSignatures, constraints},
    types::{GenericParameterType, NominalType, TypeId},
};
use kagari_types::{
    language::{Protocol, role::LangRole},
    variant::VariantShape,
    visibility::Visibility,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    sync::Arc,
};

pub mod implementations;
mod interfaces;
mod native;
pub mod protocols;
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
    pub ty: TypeId,
    /// Semantic identity and authoritative source navigation site.
    pub declaration: Declaration,
}

/// An inherent constant selected by its receiver pattern and impl requirements.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InherentConstSignature {
    /// Exact declaring lowering and initializer slot used to project the owner's checked value.
    pub(crate) source: SourceDeclRef,
    pub(crate) site: Declaration,
    pub(crate) owner: TypeId,
    pub(crate) generic_params: Vec<GenericParameterType>,
    pub(crate) bounds: GenericBounds,
    pub(crate) visibility: Visibility,
    pub(crate) ty: TypeId,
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
    pub owner: TypeId,
    /// Declared access boundary checked when selecting this member.
    pub visibility: Visibility,
    /// Checked callable contract, including generic binders and implementation provenance.
    pub function: TypedFunction,
}

/// Shared nominal struct contract with typed field slots and generic requirements.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructSignature {
    /// Canonical semantic definition identity used as the catalog key.
    pub id: DefinitionId,
    /// Generic binders in declaration order, identified by owner and position.
    pub generic_params: Vec<GenericParameterType>,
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
    pub generic_params: Vec<GenericParameterType>,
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
    /// True only for the checked canonical `Result::Err` variant.
    pub reports_failure: bool,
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
    pub payload: Vec<TypeId>,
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
    pub generic_params: Vec<GenericParameterType>,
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
#[derive(Clone, Default)]
pub struct AggregateCatalog {
    indexes: Arc<CatalogIndexes>,
    /// `None` denotes the workspace catalog, not an empty module view.
    reachable: Option<Arc<BTreeSet<ModuleIdentity>>>,
}

#[derive(Clone, Default)]
struct CatalogIndexes {
    /// Language role → registered definition ID. Views still gate the declaration lookup.
    language_items: BTreeMap<LangRole, DefinitionId>,
    modules: BTreeMap<ModuleIdentity, ModuleIndexes>,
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
    /// Trait impl ID → implemented trait, receiver type pattern, bounds and member mappings.
    implementations: BTreeMap<DefinitionId, Arc<ImplementationSignature>>,
    /// Trait method ID → (trait ID, index in the trait's `methods` list).
    methods: BTreeMap<DefinitionId, (DefinitionId, usize)>,
    /// Inherent method ID → receiver type and method signature.
    inherent_methods: BTreeMap<DefinitionId, Arc<InherentMethodSignature>>,
    inherent_consts: BTreeMap<DefinitionId, Arc<InherentConstSignature>>,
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

impl PartialEq for AggregateCatalog {
    fn eq(&self, other: &Self) -> bool {
        self.reachable == other.reachable
            && (Arc::ptr_eq(&self.indexes, &other.indexes)
                || (self.indexes.language_items == other.indexes.language_items
                    && self.visible_modules().eq(other.visible_modules())))
    }
}

impl Eq for AggregateCatalog {}

impl fmt::Debug for AggregateCatalog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AggregateCatalog")
            .field("reachable", &self.reachable)
            .finish_non_exhaustive()
    }
}

impl AggregateCatalog {
    fn module_indexes(&self, module: &ModuleIdentity) -> Option<&ModuleIndexes> {
        if self.reachable.is_some() && !self.includes_module(module) {
            return None;
        }
        self.indexes.modules.get(module)
    }

    fn visible_modules(&self) -> impl Iterator<Item = (&ModuleIdentity, &ModuleIndexes)> {
        let all = self
            .reachable
            .is_none()
            .then(|| self.indexes.modules.iter());
        all.into_iter().flatten().chain(
            self.reachable
                .iter()
                .flat_map(|modules| modules.iter())
                .filter_map(|module| self.indexes.modules.get_key_value(module)),
        )
    }

    /// Returns the installed declaration for a supported language protocol, or `None` if its role/trait is absent.
    pub fn language_trait(&self, protocol: Protocol) -> Option<NominalType> {
        let declaration = self.protocol(protocol)?.clone();
        Some(NominalType {
            declaration,
            arguments: vec![],
            associated_types: BTreeMap::new(),
        })
    }

    pub(crate) fn protocol(&self, protocol: Protocol) -> Option<&DefinitionId> {
        self.indexes
            .language_items
            .get(&LangRole::from_protocol(protocol)?)
            .filter(|id| self.trait_(id).is_some())
    }

    pub(crate) fn associated_member(
        &self,
        owner: &DefinitionId,
        name: &str,
    ) -> Option<&DefinitionId> {
        self.trait_(owner)?
            .associated_types
            .keys()
            .find(|id| id.name() == Some(name) && id.occurrence() == Some(0))
    }

    pub(crate) fn includes_module(&self, module: &ModuleIdentity) -> bool {
        self.reachable
            .as_ref()
            .is_some_and(|reachable| reachable.contains(module))
    }

    pub(crate) fn language_enum(&self, name: &DefinitionId) -> Option<&DefinitionId> {
        self.module_indexes(name.module())?
            .enumerations
            .get_key_value(name)
            .map(|(id, _)| id)
    }

    /// Checks whether intrinsic protocol rules apply under the supplied generic bounds.
    pub fn intrinsic_implementation(
        &self,
        interface: &NominalType,
        ty: &TypeId,
        bounds: &GenericBounds,
    ) -> bool {
        builtin_traits::intrinsic_applies(interface, ty, self, bounds)
    }

    pub(crate) fn add_module(
        &mut self,
        lowered: &LoweredModule,
        declarations: &Declarations,
        signatures: &ModuleSignatures,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        cancel.check()?;
        let Some(unit) = declarations.source_unit(lowered) else {
            return Ok(());
        };
        assert!(
            self.reachable.is_none(),
            "only build workspace aggregate indexes"
        );
        let indexes = Arc::make_mut(&mut self.indexes);
        indexes.language_items.extend(
            declarations
                .language_items
                .iter()
                .map(|(role, id)| (*role, id.clone())),
        );
        let identity = lowered.source.module_identity();
        let module = indexes.modules.entry(identity.clone()).or_default();
        module.add_signatures(lowered, unit, declarations, signatures, cancel)?;
        if module.is_empty() {
            indexes.modules.remove(identity);
        }
        Ok(())
    }

    /// Shares the stored signatures and selects the root's transitive import closure.
    pub(crate) fn for_module(
        &self,
        root: &ModuleIdentity,
        graph: &ModuleGraph,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        let mut reachable = BTreeSet::new();
        let mut pending = vec![root];
        while let Some(module) = pending.pop() {
            cancel.check()?;
            if let Some(node) = graph.node(module)
                && reachable.insert(module.clone())
            {
                pending.extend(node.dependencies());
            }
        }
        if let Some(parent) = &self.reachable {
            reachable.retain(|module| parent.contains(module));
        }
        cancel.check()?;
        Ok(Self {
            indexes: self.indexes.clone(),
            reachable: Some(Arc::new(reachable)),
        })
    }
}

impl ModuleIndexes {
    fn is_empty(&self) -> bool {
        self.native_types.is_empty()
            && self.structures.is_empty()
            && self.enumerations.is_empty()
            && self.traits.is_empty()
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
            self.native_types.insert(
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
            self.structures.insert(
                id.clone(),
                Arc::new(StructSignature {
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
                            .type_table()
                            .type_ref(*ty)
                            .expect("signature query visits every payload type")
                            .ty
                            .clone(),
                    );
                }
                self.variants
                    .insert(variant_id.clone(), (id.clone(), variants.len()));
                variants.push(VariantSignature {
                    reports_failure: false,
                    shape: variant.shape.clone(),
                    id: variant_id.clone(),
                    owner: id.clone(),
                    slot: variant.id.slot(),
                    name: variant.name.clone(),
                    payload,
                    declaration: declaration.clone(),
                });
            }
            let mut signature = EnumSignature {
                id: id.clone(),
                generic_params: declarations.parameters_of(id),
                bounds: signatures
                    .type_bounds(id)
                    .expect("checked type constraints")
                    .clone(),
                declaration: declaration.clone(),
                variants,
            };
            if enumeration.visibility == Visibility::Public {
                derive_failure_origin(&mut signature);
            }
            self.enumerations.insert(id.clone(), Arc::new(signature));
        }
        self.add_traits(lowered, declarations, signatures, cancel)?;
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
            self.implementation_constants
                .insert(owner.clone(), constants);
        }
        for implementation in &lowered.module.headers.impls {
            cancel.check()?;
            if implementation.trait_ref.is_some() {
                continue;
            }
            let Some(owner) = implementation
                .for_type
                .and_then(|ty| signatures.type_table().type_ref(ty))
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
                let Some(ty) = signatures.type_table().type_ref(member.ty) else {
                    continue;
                };
                self.inherent_consts.insert(
                    key.clone(),
                    Arc::new(InherentConstSignature {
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
                            signatures.type_table(),
                        ),
                        visibility: lowered.module.constant(id).visibility,
                    }),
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
                    Arc::new(InherentMethodSignature {
                        id: SourceDeclRef {
                            unit,
                            item: SourceItem::Function(method.function),
                        },
                        declaration: declaration.clone(),
                        site: site.clone(),
                        owner: owner.clone(),
                        visibility: lowered_function.visibility,
                        function: function.clone(),
                    }),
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
            self.fields
                .insert(id.clone(), (owner.clone(), result.len()));
            result.push(FieldSignature {
                id: id.clone(),
                owner: owner.clone(),
                slot: field.id.slot(),
                name: field.name.clone(),
                visibility: field.visibility,
                writeability: field.writeability,
                ty: signatures
                    .type_table()
                    .field_type(field.id)
                    .unwrap_or(TypeId::Error),
                declaration: declaration.clone(),
            });
        }
        Ok(result)
    }
}

impl AggregateCatalog {
    /// Visits Native type interfaces, including declaration-only inputs.
    pub fn native_types(&self) -> impl Iterator<Item = &NativeTypeSignature> {
        self.visible_modules()
            .flat_map(|(_, module)| module.native_types.values().map(Arc::as_ref))
    }

    /// Borrows a Native type contract by canonical definition identity.
    pub fn native_type(&self, id: &DefinitionId) -> Option<&NativeTypeSignature> {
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
    ) -> Option<&DefinitionId> {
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

    /// Inherent constant definitions reachable from this module; access still requires visibility and a matching receiver.
    pub(crate) fn inherent_consts(
        &self,
    ) -> impl Iterator<Item = (DefinitionId, &InherentConstSignature)> {
        self.visible_modules()
            .flat_map(|(_, module)| &module.inherent_consts)
            .map(|(id, item)| (id.clone(), item.as_ref()))
    }

    /// Original declaration site of a directly selected inherent constant.
    pub fn inherent_const_site(&self, id: DefinitionId) -> Option<&Declaration> {
        Some(
            &self
                .module_indexes(id.module())?
                .inherent_consts
                .get(&id)?
                .site,
        )
    }

    /// Visits inherent method contracts in definition-key order.
    pub fn inherent_methods(&self) -> impl Iterator<Item = &InherentMethodSignature> {
        self.visible_modules()
            .flat_map(|(_, module)| module.inherent_methods.values().map(Arc::as_ref))
    }

    /// Visits enum contracts in definition-key order.
    pub fn enumerations(&self) -> impl Iterator<Item = &EnumSignature> {
        self.visible_modules()
            .flat_map(|(_, module)| module.enumerations.values().map(Arc::as_ref))
    }

    /// Borrows an enum contract, or `None` if the definition is not in this catalog.
    pub fn enumeration(&self, id: &DefinitionId) -> Option<&EnumSignature> {
        self.module_indexes(id.module())?
            .enumerations
            .get(id)
            .map(Arc::as_ref)
    }

    /// Finds a canonical variant through its owner/slot reverse index.
    pub fn variant(&self, id: &DefinitionId) -> Option<&VariantSignature> {
        let (owner, slot) = self.module_indexes(id.module())?.variants.get(id)?;
        self.enumeration(owner)?
            .variants
            .get(*slot)
            .filter(|variant| &variant.id == id)
    }

    /// Visits struct contracts in definition-key order.
    pub fn structures(&self) -> impl Iterator<Item = &StructSignature> {
        self.visible_modules()
            .flat_map(|(_, module)| module.structures.values().map(Arc::as_ref))
    }

    /// Borrows a struct contract, or `None` if the definition is not in this catalog.
    pub fn structure(&self, id: &DefinitionId) -> Option<&StructSignature> {
        self.module_indexes(id.module())?
            .structures
            .get(id)
            .map(Arc::as_ref)
    }

    /// Finds a canonical field through its owner/slot reverse index.
    pub fn field(&self, id: &DefinitionId) -> Option<&FieldSignature> {
        let (owner, slot) = self.module_indexes(id.module())?.fields.get(id)?;
        let fields = if let Some(structure) = self.structure(owner) {
            &structure.fields
        } else {
            &self.native_type(owner)?.fields
        };
        fields.get(*slot).filter(|field| &field.id == id)
    }
}
