//! Declaration and binding identities owned by one semantic analysis.
use kagari_types::{declaration::names::NameNamespace, language::role::LangRole};

use crate::{
    collections::HashMap,
    hir::{
        ids::{
            BodyOwner, FieldId, GenericParamId, HirOwner, ImplId, NativeTypeId, TypeRefId,
            VariantId,
        },
        item::{Module, function::FunctionKind},
        ty::TypeKind,
    },
    imports::{
        NamespaceId, SourceItem, SourceUnit,
        catalog::{LookupContext, LookupResult, NamespaceCatalog},
        types::ImportedTypes,
    },
    language::types::TypeConstructor,
    lower::LoweredModule,
    resolver::{
        resolved::{DeclarationNames, ResolvedName, ResolvedNames},
        table::NameTable,
    },
    types::GenericParameterType,
};
use kagari_common::{
    cancellation::{CancellationToken, Cancelled},
    identity::{
        DefinitionKind, ModuleIdentity,
        definition::DefinitionId,
        references::{DefinitionReferenceError, check_cancel},
    },
    span::Span,
};
use kagari_source::{identity::FileSpan, source::SourceFile};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

static NEXT_ANALYSIS: AtomicU64 = AtomicU64::new(1);

/// Distinguishes analyses even when they use the same text revision with different inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AnalysisId(u64);

/// Analysis-qualified identity of a parameter or local binding for navigation.
///
/// Combines an analysis identity, a named owning-body definition and the resolved
/// local slot. Equal source text/slot numbers in another analysis do not identify
/// the same binding. Unlike a portable definition path, this is snapshot-local.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BindingId {
    /// Analysis instance that owns the binding record.
    pub analysis: AnalysisId,
    /// Named definition identity of the owning function or constant.
    pub body: DefinitionId,
    /// Parameter/local resolver handle qualified by the enclosing analysis/body.
    slot: ResolvedName,
}

/// Semantic declaration identity, distinguishing nominal definitions, binders and body locals.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum DeclarationId {
    /// Canonical identity of a named definition.
    Definition(DefinitionId),
    /// A binder identified by its declaring owner and ordinal, not spelling.
    GenericParameter {
        /// Definition that declares this generic parameter.
        owner: DefinitionId,
        /// Zero-based parameter position within that owner.
        position: usize,
    },
    /// A parameter/local binding valid only in its owning analysis.
    Binding(BindingId),
}

/// Authoritative attribution of a declaration, not executable installation evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeclarationOrigin {
    /// Exact physical source coordinates, including exported declaration sources.
    Source(FileSpan),
}

/// Semantic identity and authoritative attribution for one declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Declaration {
    /// Named definition, generic binder or analysis-local binding identity.
    pub id: DeclarationId,
    /// Display spelling; identity is carried separately.
    pub name: String,
    /// Exact source coordinates in the owning revision.
    pub origin: DeclarationOrigin,
}

impl Declaration {
    /// Returns the exact authored navigation destination.
    pub fn source_location(&self) -> Option<FileSpan> {
        let DeclarationOrigin::Source(location) = self.origin;
        Some(location)
    }

    /// Returns the declaration range used by diagnostics.
    pub(crate) fn diagnostic_span(&self) -> Span {
        let DeclarationOrigin::Source(location) = self.origin;
        location.range
    }
}

/// Declaration identities and source sites collected before and during body analysis.
///
/// ```text
/// resolved local/member handle -> targets -> Declaration { id, name, origin }
/// DeclarationId               -> identities -> local/member handle -> targets
/// generic parameter           -> owner definition + ordinal
/// parameter/local binding     -> AnalysisId + named body definition + local slot
/// ```
///
/// The source catalog shares authored names across analysis stages. `with_bindings`
/// adds parameters and locals under those existing body identities.
/// Import lookup tables are shared inputs, not copied into every declaration.
#[derive(Debug, Clone)]
pub struct Declarations {
    /// Validated language-role identities used by ordinary syntax and protocol checking.
    pub(crate) language_items: BTreeMap<LangRole, DefinitionId>,
    /// Type/variant projections selected by this module's resolved imports.
    pub(crate) imported_types: ImportedTypes,
    /// Module-level name table used to resolve declaration references.
    pub(crate) names: Arc<NameTable>,
    /// Shared access-checked namespace catalog.
    catalog: Arc<NamespaceCatalog>,
    analysis: AnalysisId,
    source: Option<Arc<SourceDeclarations>>,
    bindings: DeclarationRecords,
    /// Omitted implementation methods declared by a resolved trait header.
    implicit_methods: HashMap<DefinitionId, HashMap<DefinitionId, DefinitionId>>,
}

#[derive(Debug, Clone, Default)]
struct DeclarationRecords {
    targets: HashMap<DeclarationKey, Declaration>,
    identities: HashMap<DeclarationId, DeclarationKey>,
}

/// One declaration inventory budget per source query, shared with implicit placements.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DeclarationBudget(usize);

impl Default for DeclarationBudget {
    fn default() -> Self {
        Self(1_000_000)
    }
}

impl DeclarationBudget {
    fn reserve(&mut self) -> Result<(), DefinitionReferenceError> {
        self.0 = self
            .0
            .checked_sub(1)
            .ok_or(DefinitionReferenceError::LimitExceeded)?;
        Ok(())
    }
}

/// Source-owned declaration records, indexed by authored handles and member names.
#[derive(Debug, Clone)]
pub(crate) struct SourceDeclarations {
    root: DefinitionId,
    records: DeclarationRecords,
    implementations: HashMap<ImplId, DefinitionId>,
    members: MemberNames,
}

type NamesByKind = HashMap<(DefinitionKind, u32), HashMap<String, DefinitionId>>;

#[derive(Debug, Clone, Default)]
struct MemberNames(HashMap<DefinitionId, NamesByKind>);

impl MemberNames {
    fn member(
        &self,
        parent: &DefinitionId,
        kind: DefinitionKind,
        name: &str,
        occurrence: u32,
    ) -> Option<&DefinitionId> {
        self.0.get(parent)?.get(&(kind, occurrence))?.get(name)
    }

    fn insert(
        &mut self,
        parent: &DefinitionId,
        kind: DefinitionKind,
        name: &str,
        occurrence: u32,
    ) -> Result<DefinitionId, DefinitionReferenceError> {
        let names = self
            .0
            .entry(parent.clone())
            .or_default()
            .entry((kind, occurrence))
            .or_default();
        if let Some(id) = names.get(name) {
            return Ok(id.clone());
        }
        let id = parent
            .child(kind, name, occurrence)
            .map_err(|_| DefinitionReferenceError::LimitExceeded)?;
        names.insert(name.into(), id.clone());
        Ok(id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum DeclarationKey {
    Name(ResolvedName),
    Field(FieldId),
    Variant(VariantId),
    GenericParameter(GenericParamId),
    AssociatedType(TypeRefId),
    AssociatedConst(TypeRefId),
}

impl From<ResolvedName> for DeclarationKey {
    fn from(value: ResolvedName) -> Self {
        Self::Name(value)
    }
}

impl Declarations {
    pub(crate) fn new(names: &DeclarationNames, lowered: &LoweredModule) -> Self {
        Self {
            language_items: BTreeMap::new(),
            imported_types: Default::default(),
            names: names.items.clone(),
            catalog: names.catalog.clone(),
            analysis: next_analysis(),
            source: names
                .catalog
                .unit_for_lowering(lowered)
                .and_then(|unit| names.catalog.source_declarations(&unit).cloned()),
            bindings: DeclarationRecords::default(),
            implicit_methods: HashMap::default(),
        }
    }
}

fn next_analysis() -> AnalysisId {
    AnalysisId(
        NEXT_ANALYSIS
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .expect("analysis identity exhausted"),
    )
}

impl SourceDeclarations {
    /// Collects authored identities before import and signature resolution.
    pub(crate) fn collect(
        lowered: &LoweredModule,
        budget: &mut DeclarationBudget,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        budget.reserve()?;
        let source = &lowered.source;
        let root = DefinitionId::root(source.module_identity().clone())
            .map_err(|_| DefinitionReferenceError::LimitExceeded)?;
        let mut builder = Builder {
            source,
            module: &lowered.module,
            cancel,
            budget,
            result: Self {
                root: root.clone(),
                records: DeclarationRecords::default(),
                implementations: HashMap::default(),
                members: MemberNames::default(),
            },
            occurrences: HashMap::default(),
        };
        let module = &lowered.module;
        for item in &module.functions {
            cancel
                .check()
                .map_err(|_| DefinitionReferenceError::Cancelled)?;
            let kind = match item.kind {
                FunctionKind::User => DefinitionKind::Function,
                FunctionKind::Local { .. }
                | FunctionKind::TraitMethod
                | FunctionKind::ImplMethod => continue,
            };
            let owner = builder.definition(
                ResolvedName::Function(item.id),
                &root,
                kind,
                &item.name,
                item.origin.diagnostic_name(item.name_span),
            )?;
            builder.generic_params(&owner, &item.generic_params);
        }
        for item in &module.consts {
            if item.owner.is_some() {
                continue;
            }
            cancel
                .check()
                .map_err(|_| DefinitionReferenceError::Cancelled)?;
            builder.definition(
                ResolvedName::Const(item.id),
                &root,
                DefinitionKind::Const,
                &item.name,
                item.origin.diagnostic_name(item.name_span),
            )?;
        }
        for item in &module.statics {
            cancel
                .check()
                .map_err(|_| DefinitionReferenceError::Cancelled)?;
            builder.definition(
                ResolvedName::Static(item.id),
                &root,
                DefinitionKind::Static,
                &item.name,
                item.origin.diagnostic_name(item.name_span),
            )?;
        }
        for item in &module.modules {
            cancel
                .check()
                .map_err(|_| DefinitionReferenceError::Cancelled)?;
            builder.definition(
                ResolvedName::Module(item.id),
                &root,
                DefinitionKind::Module,
                &item.name,
                item.origin.diagnostic_name(item.name_span),
            )?;
        }
        for item in &module.type_aliases {
            cancel
                .check()
                .map_err(|_| DefinitionReferenceError::Cancelled)?;
            let owner = builder.definition(
                ResolvedName::TypeAlias(item.id),
                &root,
                DefinitionKind::TypeAlias,
                &item.name,
                item.origin.diagnostic_name(item.name_span),
            )?;
            builder.generic_params(&owner, &item.generic_params);
        }
        for item in &module.native_types {
            cancel
                .check()
                .map_err(|_| DefinitionReferenceError::Cancelled)?;
            let owner = builder.definition(
                ResolvedName::NativeType(item.id),
                &root,
                item.definition_kind(),
                &item.name,
                item.origin.diagnostic_name(item.name_span),
            )?;
            builder.generic_params(&owner, &item.generic_params);
            for field in &item.fields {
                cancel
                    .check()
                    .map_err(|_| DefinitionReferenceError::Cancelled)?;
                let id = builder.identity(&owner, DefinitionKind::Field, &field.name)?;
                builder.insert(
                    DeclarationKey::Field(field.id),
                    DeclarationId::Definition(id),
                    &field.name,
                    field.diagnostic_name_span(),
                );
            }
        }
        for item in &module.structs {
            cancel
                .check()
                .map_err(|_| DefinitionReferenceError::Cancelled)?;
            let owner = builder.definition(
                ResolvedName::Struct(item.id),
                &root,
                DefinitionKind::Struct,
                &item.name,
                item.origin.diagnostic_name(item.name_span),
            )?;
            builder.generic_params(&owner, &item.generic_params);
            for field in &item.fields {
                cancel
                    .check()
                    .map_err(|_| DefinitionReferenceError::Cancelled)?;
                let id = builder.identity(&owner, DefinitionKind::Field, &field.name)?;
                builder.insert(
                    DeclarationKey::Field(field.id),
                    DeclarationId::Definition(id),
                    &field.name,
                    field.diagnostic_name_span(),
                );
            }
        }
        for item in &module.enums {
            cancel
                .check()
                .map_err(|_| DefinitionReferenceError::Cancelled)?;
            let owner = builder.definition(
                ResolvedName::Enum(item.id),
                &root,
                DefinitionKind::Enum,
                &item.name,
                item.origin.diagnostic_name(item.name_span),
            )?;
            builder.generic_params(&owner, &item.generic_params);
            for variant in &item.variants {
                cancel
                    .check()
                    .map_err(|_| DefinitionReferenceError::Cancelled)?;
                let id = builder.identity(&owner, DefinitionKind::Variant, &variant.name)?;
                builder.insert(
                    DeclarationKey::Variant(variant.id),
                    DeclarationId::Definition(id),
                    &variant.name,
                    variant.diagnostic_name_span(),
                );
            }
        }
        for item in &module.traits {
            cancel
                .check()
                .map_err(|_| DefinitionReferenceError::Cancelled)?;
            let owner = builder.definition(
                ResolvedName::Trait(item.id),
                &root,
                DefinitionKind::Trait,
                &item.name,
                item.origin.diagnostic_name(item.name_span),
            )?;
            builder.generic_params(&owner, &item.generic_params);
            for method in &item.methods {
                cancel
                    .check()
                    .map_err(|_| DefinitionReferenceError::Cancelled)?;
                let function = &module.functions[method.function.index()];
                let method_owner = builder.definition(
                    ResolvedName::Function(method.function),
                    &owner,
                    DefinitionKind::Method,
                    &method.name,
                    function.origin.diagnostic_name(function.name_span),
                )?;
                builder.generic_params(&method_owner, &function.generic_params);
            }
        }
        for item in &module.impls {
            cancel
                .check()
                .map_err(|_| DefinitionReferenceError::Cancelled)?;
            let owner = builder.identity(&root, DefinitionKind::Impl, "")?;
            builder
                .result
                .implementations
                .insert(item.id, owner.clone());
            builder.generic_params(&owner, &item.generic_params);
            for method in &item.methods {
                cancel
                    .check()
                    .map_err(|_| DefinitionReferenceError::Cancelled)?;
                let function = &module.functions[method.function.index()];
                let method_owner = builder.definition(
                    ResolvedName::Function(method.function),
                    &owner,
                    DefinitionKind::Method,
                    &method.name,
                    function.origin.diagnostic_name(function.name_span),
                )?;
                builder.generic_params(&method_owner, &function.generic_params);
            }
        }
        for (members, owner) in module
            .traits
            .iter()
            .filter_map(|item| {
                builder
                    .result
                    .definition(ResolvedName::Trait(item.id))
                    .cloned()
                    .map(|owner| (&item.associated_consts, owner))
            })
            .chain(module.impls.iter().filter_map(|item| {
                builder
                    .result
                    .implementations
                    .get(&item.id)
                    .cloned()
                    .map(|owner| (&item.associated_consts, owner))
            }))
            .collect::<Vec<_>>()
        {
            for member in members {
                let id = builder.identity(&owner, DefinitionKind::Const, &member.name)?;
                builder.insert(
                    DeclarationKey::AssociatedConst(member.name_ref),
                    DeclarationId::Definition(id.clone()),
                    &member.name,
                    member.origin.diagnostic_name(member.name_span),
                );
                if let Some(initializer) = member.initializer {
                    let item = module.constant(initializer);
                    // Header and initializer share identity; reverse lookup retains the
                    // executable initializer's local handle rather than its header alias.
                    builder.insert(
                        ResolvedName::Const(initializer),
                        DeclarationId::Definition(id),
                        &member.name,
                        item.origin.diagnostic_name(item.name_span),
                    );
                }
            }
        }
        for function in &module.functions {
            let FunctionKind::Local { block } = function.kind else {
                continue;
            };
            let parent = match block.owner() {
                HirOwner::Body(BodyOwner::Function(id)) => builder
                    .result
                    .definition(ResolvedName::Function(id))
                    .cloned(),
                HirOwner::Body(BodyOwner::Const(id)) => {
                    builder.result.definition(ResolvedName::Const(id)).cloned()
                }
                HirOwner::Body(BodyOwner::Static(id)) => {
                    builder.result.definition(ResolvedName::Static(id)).cloned()
                }
                _ => None,
            }
            .ok_or(DefinitionReferenceError::InvalidContract)?;
            let owner = builder.definition(
                ResolvedName::Function(function.id),
                &parent,
                DefinitionKind::Function,
                &function.name,
                function.origin.diagnostic_name(function.name_span),
            )?;
            builder.generic_params(&owner, &function.generic_params);
        }
        for (members, owner) in module
            .traits
            .iter()
            .filter_map(|item| {
                builder
                    .result
                    .definition(ResolvedName::Trait(item.id))
                    .cloned()
                    .map(|owner| (&item.associated_types, owner))
            })
            .chain(module.impls.iter().filter_map(|item| {
                builder
                    .result
                    .implementations
                    .get(&item.id)
                    .cloned()
                    .map(|owner| (&item.associated_types, owner))
            }))
            .collect::<Vec<_>>()
        {
            for member in members {
                cancel
                    .check()
                    .map_err(|_| DefinitionReferenceError::Cancelled)?;
                let id = builder.identity(&owner, DefinitionKind::AssociatedType, &member.name)?;
                builder.insert(
                    DeclarationKey::AssociatedType(member.name_ref),
                    DeclarationId::Definition(id.clone()),
                    &member.name,
                    member.origin.diagnostic_name(member.name_span),
                );
                builder.generic_params(&id, &member.generic_params);
            }
        }
        cancel
            .check()
            .map_err(|_| DefinitionReferenceError::Cancelled)?;
        Ok(builder.result)
    }

    pub(crate) fn root(&self) -> &DefinitionId {
        &self.root
    }

    pub(crate) fn member(
        &self,
        parent: &DefinitionId,
        kind: DefinitionKind,
        name: &str,
        occurrence: u32,
    ) -> Option<&DefinitionId> {
        self.members.member(parent, kind, name, occurrence)
    }

    pub(crate) fn definition(&self, name: ResolvedName) -> Option<&DefinitionId> {
        let DeclarationId::Definition(id) = &self.records.targets.get(&name.into())?.id else {
            return None;
        };
        Some(id)
    }
}

impl Declarations {
    /// Adds resolved parameter/local declarations using this analysis and the owning body's declaration identity.
    pub(crate) fn with_bindings(
        mut self,
        lowered: &LoweredModule,
        names: &ResolvedNames,
        cancel: &CancellationToken,
    ) -> Self {
        // Cached named declarations do not extend the lifetime of local handles.
        // Invalid source identities remain available to recovery queries, but
        // their declaration diagnostic prevents executable adoption.
        if !lowered.source.module_identity().within_path_limit() {
            return self;
        }
        self.analysis = next_analysis();
        self.bindings = DeclarationRecords::default();
        let analysis = self.analysis;
        for binding in names.bindings() {
            if cancel.check().is_err() {
                break;
            }
            let owner = match binding.owner {
                BodyOwner::Function(id) => ResolvedName::Function(id),
                BodyOwner::Const(id) => ResolvedName::Const(id),
                BodyOwner::Static(id) => ResolvedName::Static(id),
            };
            let body = self
                .definition(owner)
                .expect("body owner is a definition")
                .clone();
            let range = match binding.resolved {
                ResolvedName::Param(id) => lowered.module.parameter(id).binding_span(),
                ResolvedName::Local(id) => lowered.module.nodes.local(id).origin.diagnostic_span(),
                ResolvedName::Function(_) => continue,
                _ => unreachable!("directory binds parameters, locals and local functions"),
            };
            self.bindings.insert(
                &lowered.source,
                binding.resolved.into(),
                DeclarationId::Binding(BindingId {
                    analysis,
                    body,
                    slot: binding.resolved,
                }),
                &binding.name,
                range,
            );
        }
        self
    }
}

struct Builder<'a> {
    source: &'a SourceFile,
    module: &'a Module,
    cancel: &'a CancellationToken,
    budget: &'a mut DeclarationBudget,
    result: SourceDeclarations,
    occurrences: HashMap<(DefinitionId, DefinitionKind, String), u32>,
}

impl Builder<'_> {
    fn generic_params(&mut self, owner: &DefinitionId, params: &[GenericParamId]) {
        let mut position = 0;
        for param in params {
            if self.cancel.check().is_err() {
                break;
            }
            let key = DeclarationKey::GenericParameter(*param);
            // Inherited parameters keep the identity of their trait/impl declaration.
            if self.result.records.targets.contains_key(&key) {
                continue;
            }
            let param = self.module.generic_parameter(*param);
            self.insert(
                key,
                DeclarationId::GenericParameter {
                    owner: owner.clone(),
                    position,
                },
                &param.name,
                param.diagnostic_name_span(),
            );
            position += 1;
        }
    }

    fn identity(
        &mut self,
        parent: &DefinitionId,
        kind: DefinitionKind,
        name: &str,
    ) -> Result<DefinitionId, DefinitionReferenceError> {
        self.cancel
            .check()
            .map_err(|_| DefinitionReferenceError::Cancelled)?;
        let occurrence = self
            .occurrences
            .entry((parent.clone(), kind, name.into()))
            .or_default();
        self.budget.reserve()?;
        let id = self
            .result
            .members
            .insert(parent, kind, name, *occurrence)?;
        *occurrence = occurrence
            .checked_add(1)
            .ok_or(DefinitionReferenceError::LimitExceeded)?;
        Ok(id)
    }

    fn definition(
        &mut self,
        key: ResolvedName,
        parent: &DefinitionId,
        kind: DefinitionKind,
        name: &str,
        range: Span,
    ) -> Result<DefinitionId, DefinitionReferenceError> {
        let id = self.identity(parent, kind, name)?;
        self.insert(key, DeclarationId::Definition(id.clone()), name, range);
        Ok(id)
    }

    fn insert(
        &mut self,
        key: impl Into<DeclarationKey>,
        id: DeclarationId,
        name: &str,
        range: Span,
    ) {
        self.result
            .records
            .insert(self.source, key.into(), id, name, range);
    }
}

impl DeclarationRecords {
    fn insert(
        &mut self,
        source: &SourceFile,
        key: DeclarationKey,
        id: DeclarationId,
        name: &str,
        range: Span,
    ) {
        let origin = DeclarationOrigin::Source(
            source
                .span(range)
                .expect("declaration range must belong to its retained source"),
        );
        self.identities.insert(id.clone(), key.clone());
        self.targets.insert(
            key,
            Declaration {
                id,
                name: name.into(),
                origin,
            },
        );
    }

    fn get(&self, id: &DeclarationId) -> Option<&Declaration> {
        self.targets.get(self.identities.get(id)?)
    }
}

#[cfg(test)]
mod tests;

impl Declarations {
    /// Canonical identity of this exact source module, when representable.
    pub fn root(&self) -> Option<&DefinitionId> {
        Some(self.source.as_ref()?.root())
    }

    pub(crate) fn member(
        &self,
        owner: &DefinitionId,
        kind: DefinitionKind,
        name: &str,
        occurrence: u32,
    ) -> Option<&DefinitionId> {
        if let Some(source) = &self.source
            && source.root().module() == owner.module()
        {
            return source.member(owner, kind, name, occurrence);
        }
        self.catalog.member(owner, kind, name, occurrence)
    }

    pub(crate) fn register_implicit_method(
        &mut self,
        owner: &DefinitionId,
        method: &DefinitionId,
        budget: &mut DeclarationBudget,
    ) -> Result<(), DefinitionReferenceError> {
        let name = method
            .name()
            .ok_or(DefinitionReferenceError::InvalidContract)?;
        let occurrence = method
            .occurrence()
            .ok_or(DefinitionReferenceError::InvalidContract)?;
        if self
            .member(owner, DefinitionKind::Method, name, occurrence)
            .is_none()
        {
            let placements = self.implicit_methods.entry(owner.clone()).or_default();
            if placements.contains_key(method) {
                return Ok(());
            }
            budget.reserve()?;
            let placement = owner
                .child(DefinitionKind::Method, name, occurrence)
                .map_err(|_| DefinitionReferenceError::LimitExceeded)?;
            placements.insert(method.clone(), placement);
        }
        Ok(())
    }

    pub(crate) fn implicit_methods<'a>(
        &'a self,
        owner: &DefinitionId,
    ) -> impl Iterator<Item = (DefinitionId, DefinitionId)> + 'a {
        self.implicit_methods
            .get(owner)
            .into_iter()
            .flat_map(|methods| {
                methods
                    .iter()
                    .map(|(method, placement)| (method.clone(), placement.clone()))
            })
    }

    pub(crate) fn owns_definition(&self, id: &DefinitionId) -> bool {
        let Some(source) = &self.source else {
            return false;
        };
        if source.root().module() != id.module() {
            return false;
        }
        if id.is_root() {
            return true;
        }
        let (Some(owner), Some(kind), Some(name), Some(occurrence)) =
            (id.parent(), id.kind(), id.name(), id.occurrence())
        else {
            return false;
        };
        source.member(owner, kind, name, occurrence).is_some()
            || self
                .implicit_methods
                .get(owner)
                .is_some_and(|methods| methods.values().any(|placement| placement == id))
    }

    pub(crate) fn native_type(&self, id: NativeTypeId) -> Option<TypeConstructor> {
        let declaration = self.definition(ResolvedName::NativeType(id))?;
        TypeConstructor::declaration(declaration.clone(), self.parameters_of(declaration).len())
    }

    /// Borrows the semantic identity assigned to a local implementation block.
    pub fn impl_identity(&self, id: ImplId) -> Option<&DefinitionId> {
        self.source.as_ref()?.implementations.get(&id)
    }

    pub(crate) fn resolve_name(
        &self,
        name: &str,
        namespace: NameNamespace,
    ) -> Option<ResolvedName> {
        self.catalog
            .resolve_name(&self.names, name, namespace, &Default::default())
            .map(|hit| hit.target.resolved(self.names.unit.as_ref()))
    }

    pub(crate) fn source_unit(&self, lowered: &LoweredModule) -> Option<SourceUnit> {
        self.names
            .source_unit()
            .cloned()
            .filter(|unit| unit.matches(lowered, &self.catalog))
    }

    /// Distinguish denied access from a missing or malformed written trait path.
    pub(crate) fn trait_path_inaccessible(
        &self,
        kind: &TypeKind,
        cancel: &CancellationToken,
    ) -> bool {
        let (TypeKind::Named(name) | TypeKind::Generic { name, .. }) = kind else {
            return false;
        };
        matches!(
            self.catalog
                .lookup_name(&self.names, name, NameNamespace::Type, cancel),
            Ok(LookupResult::Inaccessible(_))
        )
    }

    pub(crate) fn top_level(
        &self,
        module: &ModuleIdentity,
        kind: DefinitionKind,
        name: &str,
    ) -> Option<&DefinitionId> {
        let unit = self.catalog.source_unit(module)?;
        let declarations = self.catalog.source_declarations(&unit)?;
        declarations.member(declarations.root(), kind, name, 0)
    }

    #[cfg(test)]
    pub(crate) fn source_root(&self, module: &ModuleIdentity) -> Option<&DefinitionId> {
        let unit = self.catalog.source_unit(module)?;
        Some(self.catalog.source_declarations(&unit)?.root())
    }

    pub(crate) fn canonical_source_name(&self, name: &DefinitionId) -> Option<&DefinitionId> {
        self.catalog.named_definition(name)
    }

    /// Resolve an implicit Native type from an actual public declaration in this request.
    pub(crate) fn language_native(
        &self,
        name: &DefinitionId,
        cancel: &CancellationToken,
    ) -> Option<DefinitionId> {
        self.catalog.language_native_source(name, cancel).ok()??;
        self.catalog.named_definition(name).cloned()
    }

    /// Check a type identity supplied by portable Native evidence against this source scope.
    pub(crate) fn resolve_definition(
        &self,
        declaration: &DefinitionId,
        namespace: NameNamespace,
        cancel: &CancellationToken,
    ) -> Result<Option<ResolvedName>, Cancelled> {
        cancel.check()?;
        let Some(unit) = &self.names.unit else {
            return Ok(None);
        };
        if self.catalog.module_for_unit(unit) == Some(declaration.module()) {
            let Some(name) = declaration.name() else {
                return Ok(None);
            };
            let hit = self.catalog.lookup_member(
                &LookupContext::new(unit),
                &NamespaceId::Module(*unit),
                name,
                namespace,
                cancel,
            )?;
            return Ok(hit.hit().and_then(|hit| {
                let resolved = hit.target.resolved(Some(unit));
                (self.definition(resolved) == Some(declaration)).then_some(resolved)
            }));
        }
        if namespace != NameNamespace::Type {
            return Ok(None);
        }
        // Some nominal surfaces are retained only for transitive checking (e.g.
        // a supertrait). Only the normal, access-checked import projection counts.
        let resolved = self
            .imported_types
            .by_declaration(declaration)
            .map(|imported| ResolvedName::Source(imported.id))
            .filter(|resolved| self.imported_types.resolved(*resolved).is_some());
        cancel.check()?;
        Ok(resolved)
    }

    pub(crate) fn resolved_variant(&self, name: ResolvedName) -> Option<&Declaration> {
        if let ResolvedName::Source(source) = &name
            && Some(&source.unit) == self.names.unit.as_ref()
            && let SourceItem::Variant(id) = source.item
        {
            return self.variant(id);
        }
        self.imported_types.variant(name)
    }

    /// Borrow an associated type header by its retained source type-name handle.
    pub fn associated_type(&self, name: TypeRefId) -> Option<&Declaration> {
        self.source
            .as_ref()?
            .records
            .targets
            .get(&DeclarationKey::AssociatedType(name))
    }

    /// Borrow an associated constant header, including a required member without an initializer.
    pub fn associated_const(&self, name: TypeRefId) -> Option<&Declaration> {
        self.source
            .as_ref()?
            .records
            .targets
            .get(&DeclarationKey::AssociatedConst(name))
    }

    /// Finds a local enum variant declaration by its arena/owner/slot ID.
    pub fn variant(&self, id: VariantId) -> Option<&Declaration> {
        self.source
            .as_ref()?
            .records
            .targets
            .get(&DeclarationKey::Variant(id))
    }

    /// Borrows canonical foreign type/variant declaration projections.
    pub fn imported_types(&self) -> &ImportedTypes {
        &self.imported_types
    }

    /// Returns the authored enclosing owner when a named local has an ambiguous sibling.
    pub fn ambiguous_local_owner(&self, name: ResolvedName) -> Option<&DefinitionId> {
        let id = self.definition(name)?;
        let owner = id.parent()?;
        if id.kind() != Some(DefinitionKind::Function)
            || !matches!(
                owner.kind(),
                Some(
                    DefinitionKind::Function
                        | DefinitionKind::Method
                        | DefinitionKind::Const
                        | DefinitionKind::Static
                )
            )
        {
            return None;
        }
        self.member(owner, DefinitionKind::Function, id.name()?, 1)?;
        Some(owner)
    }

    /// Resolves a selected name to its canonical definition ID.
    pub fn definition(&self, name: ResolvedName) -> Option<&DefinitionId> {
        match &self.target(name)?.id {
            DeclarationId::Definition(id) => Some(id),
            _ => None,
        }
    }

    /// Finds a local name target for a definition identity; field/member-only keys return `None`.
    pub fn definition_target(&self, id: &DefinitionId) -> Option<ResolvedName> {
        match self
            .source
            .as_ref()?
            .records
            .identities
            .get(&DeclarationId::Definition(id.clone()))?
        {
            DeclarationKey::Name(name) => Some(*name),
            _ => None,
        }
    }

    pub(crate) fn generic_type(&self, id: GenericParamId) -> Option<GenericParameterType> {
        let declaration = self.generic_parameter(id)?;
        let DeclarationId::GenericParameter { owner, position } = &declaration.id else {
            return None;
        };
        Some(GenericParameterType {
            owner: owner.into(),
            position: *position,
            name: declaration.name.clone(),
        })
    }

    /// Returns the instance identity used to prevent cross-analysis binding lookup.
    pub fn analysis_id(&self) -> AnalysisId {
        self.analysis
    }

    /// Parameters declared by this owner, in declaration order. Inherited method
    /// binders keep their original owner and are not included here.
    pub fn parameters_of(&self, owner: &DefinitionId) -> Vec<GenericParameterType> {
        let mut params = self
            .iter()
            .filter_map(|declaration| {
                let DeclarationId::GenericParameter {
                    owner: declared_owner,
                    position,
                } = &declaration.id
                else {
                    return None;
                };
                (declared_owner == owner).then(|| GenericParameterType {
                    owner: declared_owner.into(),
                    position: *position,
                    name: declaration.name.clone(),
                })
            })
            .collect::<Vec<_>>();
        params.sort_by_key(|parameter| parameter.position);
        params
    }

    /// Finds declaration metadata for a resolved name, including eligible local/imported variants.
    pub fn target(&self, name: ResolvedName) -> Option<&Declaration> {
        let key = DeclarationKey::Name(name);
        self.bindings
            .targets
            .get(&key)
            .or_else(|| self.source.as_ref()?.records.targets.get(&key))
            .or_else(|| self.resolved_variant(name))
    }

    /// Finds a local struct field declaration, or `None` if not recorded.
    pub fn field(&self, field: FieldId) -> Option<&Declaration> {
        self.source
            .as_ref()?
            .records
            .targets
            .get(&DeclarationKey::Field(field))
    }

    /// Finds the declaration-site record for a local generic-parameter handle.
    pub fn generic_parameter(&self, id: GenericParamId) -> Option<&Declaration> {
        self.source
            .as_ref()?
            .records
            .targets
            .get(&DeclarationKey::GenericParameter(id))
    }

    /// A binding from another analysis is rejected, even if its arena slot coincides.
    pub fn get(&self, id: &DeclarationId) -> Option<&Declaration> {
        self.bindings
            .get(id)
            .or_else(|| self.source.as_ref()?.records.get(id))
    }

    /// Visits stored declaration records in unspecified hash-map order.
    pub fn iter(&self) -> impl Iterator<Item = &Declaration> {
        self.source
            .iter()
            .flat_map(|source| source.records.targets.values())
            .chain(self.bindings.targets.values())
    }
}
