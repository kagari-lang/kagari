//! Declaration inventory shared by the import graph and semantic analysis.

use crate::{
    collections::HashMap,
    hir::{
        attribute::AssociatedOwner,
        ids::{BodyOwner, FieldId, GenericParamId, HirOwner, ImplId, ModuleId, TypeRefId},
        item::{Item, Module, function::FunctionKind},
    },
    imports::SourceItem,
    lower::LoweredModule,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind,
        definition::DefinitionId,
        references::{DefinitionReferenceError, check_cancel},
    },
    span::Span,
};
use kagari_source::{identity::FileSpan, source::SourceFile};
use kagari_types::language::Protocol;
use std::sync::Arc;

/// One validated request supplied by Sema in canonical order for this lowering.
/// For `#[derive(Hash)] struct Key<T>`, `owner` is the struct and `site` covers
/// `Hash`. Only Sema interprets the protocol and binds its Core declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeriveRequest {
    pub owner: SourceItem,
    pub protocol: Protocol,
    pub site: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SourceDeclarationId {
    Definition(DefinitionId),
    GenericParameter {
        owner: DefinitionId,
        position: usize,
    },
}

#[derive(Debug, Clone)]
pub struct SourceDeclaration {
    pub id: SourceDeclarationId,
    pub name: String,
    pub origin: FileSpan,
}

#[derive(Debug, Clone, Default)]
struct DeclarationRecords {
    targets: HashMap<SourceKey, SourceDeclaration>,
    identities: HashMap<SourceDeclarationId, SourceKey>,
}

/// Source-owned declaration records, indexed by authored handles and member names.
#[derive(Debug, Clone)]
pub struct SourceDeclarations {
    root: DefinitionId,
    records: DeclarationRecords,
    /// Authored headers by ImplId, followed by one identity per request.
    implementations: Vec<DefinitionId>,
    requests: Option<Arc<[DeriveRequest]>>,
    /// Installed occurrence to combined slot, omitted for the identity permutation.
    reordered_impls: Option<Vec<u32>>,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SourceKey {
    Item(SourceItem),
    Module(ModuleId),
    Field(FieldId),
    GenericParameter(GenericParamId),
    /// Canonical request slot and binder position within the generated impl.
    GeneratedParameter(usize, usize),
    AssociatedType(TypeRefId),
    AssociatedConst(TypeRefId),
}

impl From<SourceItem> for SourceKey {
    fn from(value: SourceItem) -> Self {
        Self::Item(value)
    }
}

impl SourceDeclarations {
    /// Collects identities before import and signature resolution.
    pub(crate) fn collect(
        lowered: &LoweredModule,
        requests: Option<&Arc<[DeriveRequest]>>,
        impl_order: Option<&[u32]>,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        let source = &lowered.source;
        let root = DefinitionId::root(source.module_identity().clone())
            .map_err(|_| DefinitionReferenceError::LimitExceeded)?;
        let mut builder = Builder {
            source,
            module: &lowered.module,
            cancel,
            result: Self {
                root: root.clone(),
                records: DeclarationRecords::default(),
                implementations: Vec::new(),
                requests: requests.cloned(),
                reordered_impls: None,
                members: MemberNames::default(),
            },
            occurrences: HashMap::default(),
        };
        let module = &lowered.module;
        for item in &module.headers.functions {
            cancel
                .check()
                .map_err(|_| DefinitionReferenceError::Cancelled)?;
            let kind = match item.kind {
                FunctionKind::User => DefinitionKind::Function,
                FunctionKind::Local { .. }
                | FunctionKind::TraitMethod(_)
                | FunctionKind::ImplMethod(_) => continue,
            };
            let owner = builder.definition(
                SourceItem::Function(item.id),
                &root,
                kind,
                &item.name,
                module.item_site(Item::Function(item.id)).name_or_full(),
            )?;
            builder.generic_params(&owner, &item.generic_params);
        }
        for item in &module.headers.consts {
            if item.owner.is_some() {
                continue;
            }
            cancel
                .check()
                .map_err(|_| DefinitionReferenceError::Cancelled)?;
            builder.definition(
                SourceItem::Const(item.id),
                &root,
                DefinitionKind::Const,
                &item.name,
                module.item_site(Item::Const(item.id)).name_or_full(),
            )?;
        }
        for item in &module.headers.statics {
            if item.owner.is_some() {
                continue;
            }
            cancel
                .check()
                .map_err(|_| DefinitionReferenceError::Cancelled)?;
            builder.definition(
                SourceItem::Static(item.id),
                &root,
                DefinitionKind::Static,
                &item.name,
                module.item_site(Item::Static(item.id)).name_or_full(),
            )?;
        }
        for item in &module.headers.modules {
            cancel
                .check()
                .map_err(|_| DefinitionReferenceError::Cancelled)?;
            builder.definition(
                SourceKey::Module(item.id),
                &root,
                DefinitionKind::Module,
                &item.name,
                module.item_site(Item::Module(item.id)).name_or_full(),
            )?;
        }
        for item in &module.headers.type_aliases {
            cancel
                .check()
                .map_err(|_| DefinitionReferenceError::Cancelled)?;
            let owner = builder.definition(
                SourceItem::TypeAlias(item.id),
                &root,
                DefinitionKind::TypeAlias,
                &item.name,
                module.item_site(Item::TypeAlias(item.id)).name_or_full(),
            )?;
            builder.generic_params(&owner, &item.generic_params);
        }
        for item in &module.headers.native_types {
            cancel
                .check()
                .map_err(|_| DefinitionReferenceError::Cancelled)?;
            let owner = builder.definition(
                SourceItem::NativeType(item.id),
                &root,
                item.definition_kind(),
                &item.name,
                module.item_site(Item::NativeType(item.id)).name_or_full(),
            )?;
            builder.generic_params(&owner, &item.generic_params);
            for field in &item.fields {
                cancel
                    .check()
                    .map_err(|_| DefinitionReferenceError::Cancelled)?;
                let id = builder.identity(&owner, DefinitionKind::Field, &field.name)?;
                builder.insert(
                    SourceKey::Field(field.id),
                    SourceDeclarationId::Definition(id),
                    &field.name,
                    module.field_site(field.id).name_or_full(),
                );
            }
        }
        for item in &module.headers.structs {
            cancel
                .check()
                .map_err(|_| DefinitionReferenceError::Cancelled)?;
            let owner = builder.definition(
                SourceItem::Struct(item.id),
                &root,
                DefinitionKind::Struct,
                &item.name,
                module.item_site(Item::Struct(item.id)).name_or_full(),
            )?;
            builder.generic_params(&owner, &item.generic_params);
            for field in &item.fields {
                cancel
                    .check()
                    .map_err(|_| DefinitionReferenceError::Cancelled)?;
                let id = builder.identity(&owner, DefinitionKind::Field, &field.name)?;
                builder.insert(
                    SourceKey::Field(field.id),
                    SourceDeclarationId::Definition(id),
                    &field.name,
                    module.field_site(field.id).name_or_full(),
                );
            }
        }
        for item in &module.headers.enums {
            cancel
                .check()
                .map_err(|_| DefinitionReferenceError::Cancelled)?;
            let owner = builder.definition(
                SourceItem::Enum(item.id),
                &root,
                DefinitionKind::Enum,
                &item.name,
                module.item_site(Item::Enum(item.id)).name_or_full(),
            )?;
            builder.generic_params(&owner, &item.generic_params);
            for variant in &item.variants {
                cancel
                    .check()
                    .map_err(|_| DefinitionReferenceError::Cancelled)?;
                let id = builder.identity(&owner, DefinitionKind::Variant, &variant.name)?;
                builder.insert(
                    SourceKey::Item(SourceItem::Variant(variant.id)),
                    SourceDeclarationId::Definition(id),
                    &variant.name,
                    module.variant_site(variant.id).name_or_full(),
                );
            }
        }
        for item in &module.headers.traits {
            cancel
                .check()
                .map_err(|_| DefinitionReferenceError::Cancelled)?;
            let owner = builder.definition(
                SourceItem::Trait(item.id),
                &root,
                DefinitionKind::Trait,
                &item.name,
                module.item_site(Item::Trait(item.id)).name_or_full(),
            )?;
            builder.generic_params(&owner, &item.generic_params);
            for method in &item.methods {
                cancel
                    .check()
                    .map_err(|_| DefinitionReferenceError::Cancelled)?;
                let function = &module.headers.functions[method.function.index()];
                let method_owner = builder.definition(
                    SourceItem::Function(method.function),
                    &owner,
                    DefinitionKind::Method,
                    &method.name,
                    module.item_site(Item::Function(function.id)).name_or_full(),
                )?;
                builder.generic_params(&method_owner, &function.generic_params);
            }
        }
        builder.implementation_ids(impl_order)?;
        for item in &module.headers.impls {
            check_cancel(cancel)?;
            let owner = builder.result.implementations[item.id.index()].clone();
            builder.generic_params(&owner, &item.generic_params);
            for method in &item.methods {
                cancel
                    .check()
                    .map_err(|_| DefinitionReferenceError::Cancelled)?;
                let function = &module.headers.functions[method.function.index()];
                let method_owner = builder.definition(
                    SourceItem::Function(method.function),
                    &owner,
                    DefinitionKind::Method,
                    &method.name,
                    module.item_site(Item::Function(function.id)).name_or_full(),
                )?;
                builder.generic_params(&method_owner, &function.generic_params);
            }
        }
        for (slot, request) in requests.into_iter().flat_map(|r| r.iter()).enumerate() {
            check_cancel(cancel)?;
            let params = match request.owner {
                SourceItem::Struct(id) => module
                    .headers
                    .structs
                    .get(id.index())
                    .map(|s| &s.generic_params),
                SourceItem::Enum(id) => module
                    .headers
                    .enums
                    .get(id.index())
                    .map(|e| &e.generic_params),
                _ => None,
            }
            .ok_or(DefinitionReferenceError::InvalidContract)?;
            let owner = builder.result.implementations[module.headers.impls.len() + slot].clone();
            for (position, &id) in params.iter().enumerate() {
                check_cancel(cancel)?;
                builder.parameter(
                    &owner,
                    position,
                    SourceKey::GeneratedParameter(slot, position),
                    id,
                );
            }
        }
        for (members, owner, source_owner) in module
            .headers
            .traits
            .iter()
            .filter_map(|item| {
                builder
                    .result
                    .definition(SourceItem::Trait(item.id))
                    .cloned()
                    .map(|owner| {
                        (
                            &item.associated_consts,
                            owner,
                            AssociatedOwner::Trait(item.id),
                        )
                    })
            })
            .chain(module.headers.impls.iter().filter_map(|item| {
                builder.result.impl_identity(item.id).cloned().map(|owner| {
                    (
                        &item.associated_consts,
                        owner,
                        AssociatedOwner::Impl(item.id),
                    )
                })
            }))
            .collect::<Vec<_>>()
        {
            for (index, member) in members.iter().enumerate() {
                let id = builder.identity(&owner, DefinitionKind::Const, &member.name)?;
                builder.insert(
                    SourceKey::AssociatedConst(member.name_ref),
                    SourceDeclarationId::Definition(id.clone()),
                    &member.name,
                    module
                        .associated_const_site(source_owner, index)
                        .name_or_full(),
                );
                if let Some(initializer) = member.initializer {
                    let item = module.constant(initializer);
                    // Header and initializer share identity; reverse lookup retains the
                    // executable initializer's local handle rather than its header alias.
                    builder.insert(
                        SourceItem::Const(initializer),
                        SourceDeclarationId::Definition(id),
                        &member.name,
                        module.item_site(Item::Const(item.id)).name_or_full(),
                    );
                }
            }
        }
        // Function slots are reserved before descending into a body. Install its
        // statics before any local functions nested inside their initializers.
        for function in &module.headers.functions {
            check_cancel(cancel)?;
            if let FunctionKind::Local { block } = function.kind {
                let parent = match block.owner() {
                    HirOwner::Body(BodyOwner::Function(id)) => {
                        builder.result.definition(SourceItem::Function(id)).cloned()
                    }
                    HirOwner::Body(BodyOwner::Const(id)) => {
                        builder.result.definition(SourceItem::Const(id)).cloned()
                    }
                    HirOwner::Body(BodyOwner::Static(id)) => {
                        builder.result.definition(SourceItem::Static(id)).cloned()
                    }
                    _ => None,
                }
                .ok_or(DefinitionReferenceError::InvalidContract)?;
                let owner = builder.definition(
                    SourceItem::Function(function.id),
                    &parent,
                    DefinitionKind::Function,
                    &function.name,
                    module.item_site(Item::Function(function.id)).name_or_full(),
                )?;
                builder.generic_params(&owner, &function.generic_params);
            }
            for &id in module.nodes.local_statics(BodyOwner::Function(function.id)) {
                check_cancel(cancel)?;
                let parent = builder
                    .result
                    .definition(SourceItem::Function(function.id))
                    .cloned()
                    .ok_or(DefinitionReferenceError::InvalidContract)?;
                builder.definition(
                    SourceItem::Static(id),
                    &parent,
                    DefinitionKind::Static,
                    &module.static_item(id).name,
                    module.item_site(Item::Static(id)).name_or_full(),
                )?;
            }
        }
        for (members, owner, source_owner) in module
            .headers
            .traits
            .iter()
            .filter_map(|item| {
                builder
                    .result
                    .definition(SourceItem::Trait(item.id))
                    .cloned()
                    .map(|owner| {
                        (
                            &item.associated_types,
                            owner,
                            AssociatedOwner::Trait(item.id),
                        )
                    })
            })
            .chain(module.headers.impls.iter().filter_map(|item| {
                builder.result.impl_identity(item.id).cloned().map(|owner| {
                    (
                        &item.associated_types,
                        owner,
                        AssociatedOwner::Impl(item.id),
                    )
                })
            }))
            .collect::<Vec<_>>()
        {
            for (index, member) in members.iter().enumerate() {
                cancel
                    .check()
                    .map_err(|_| DefinitionReferenceError::Cancelled)?;
                let id = builder.identity(&owner, DefinitionKind::AssociatedType, &member.name)?;
                builder.insert(
                    SourceKey::AssociatedType(member.name_ref),
                    SourceDeclarationId::Definition(id.clone()),
                    &member.name,
                    module
                        .associated_type_site(source_owner, index)
                        .name_or_full(),
                );
                builder.generic_params(&id, &member.generic_params);
            }
        }
        cancel
            .check()
            .map_err(|_| DefinitionReferenceError::Cancelled)?;
        Ok(builder.result)
    }

    pub fn root(&self) -> &DefinitionId {
        &self.root
    }

    /// Finds a member under its canonical owner and occurrence.
    pub fn member(
        &self,
        parent: &DefinitionId,
        kind: DefinitionKind,
        name: &str,
        occurrence: u32,
    ) -> Option<&DefinitionId> {
        if kind == DefinitionKind::Impl {
            if parent != &self.root || !name.is_empty() {
                return None;
            }
            return self
                .implementations
                .get(self.slot_for_occurrence(occurrence)?);
        }
        self.members.member(parent, kind, name, occurrence)
    }

    pub(crate) fn source_definition(&self, item: SourceItem) -> Option<&DefinitionId> {
        self.definition(item)
    }

    pub fn definition(&self, key: impl Into<SourceKey>) -> Option<&DefinitionId> {
        let SourceDeclarationId::Definition(id) = &self.records.targets.get(&key.into())?.id else {
            return None;
        };
        Some(id)
    }

    pub(super) fn origin(&self, key: impl Into<SourceKey>) -> Option<FileSpan> {
        self.records
            .targets
            .get(&key.into())
            .map(|record| record.origin)
    }

    pub fn key(&self, id: &SourceDeclarationId) -> Option<SourceKey> {
        self.records.identities.get(id).copied()
    }

    pub fn records(&self) -> impl Iterator<Item = (SourceKey, &SourceDeclaration)> {
        self.records
            .targets
            .iter()
            .map(|(key, record)| (*key, record))
    }

    /// True when an installed anonymous impl has moved from its source ordinal.
    pub fn reordered_impls(&self) -> bool {
        self.reordered_impls.is_some()
    }

    fn requests(&self) -> &[DeriveRequest] {
        self.requests.as_deref().unwrap_or_default()
    }

    pub(super) fn shares_requests(&self, requests: Option<&Arc<[DeriveRequest]>>) -> bool {
        match (&self.requests, requests) {
            (Some(old), Some(new)) => Arc::ptr_eq(old, new),
            (None, None) => true,
            _ => false,
        }
    }

    fn authored_count(&self) -> usize {
        self.implementations.len() - self.requests().len()
    }

    fn slot_for_occurrence(&self, occurrence: u32) -> Option<usize> {
        Some(match &self.reordered_impls {
            Some(inverse) => *inverse.get(occurrence as usize)? as usize,
            None => occurrence as usize,
        })
    }

    fn impl_slot(&self, owner: &DefinitionId) -> Option<usize> {
        let slot = self.slot_for_occurrence(owner.occurrence()?)?;
        (self.implementations.get(slot)? == owner).then_some(slot)
    }

    /// Identities in authored order followed by canonical request order.
    pub fn implementation_ids(&self) -> &[DefinitionId] {
        &self.implementations
    }

    /// Resolve only an authored block against this specific source arena.
    pub fn impl_target(&self, owner: &DefinitionId) -> Option<ImplId> {
        let slot = self.impl_slot(owner)?;
        (slot < self.authored_count()).then(|| ImplId::new(slot))
    }

    pub fn impl_identity(&self, id: ImplId) -> Option<&DefinitionId> {
        self.implementations[..self.authored_count()].get(id.index())
    }

    /// Generated implementation identities paired with their exact request sites.
    pub fn derived_impls(&self) -> impl Iterator<Item = (&DefinitionId, &DeriveRequest)> {
        self.implementations[self.authored_count()..]
            .iter()
            .zip(self.requests())
    }

    /// Find the requests for one receiver in canonical name order. Distinct
    /// declarations may have the same spelling during error recovery.
    pub fn derived_impls_for<'a>(
        &'a self,
        receiver: &'a DefinitionId,
    ) -> impl Iterator<Item = (&'a DefinitionId, &'a DeriveRequest)> {
        let name = receiver.name();
        let owner =
            |request: &DeriveRequest| self.definition(request.owner).expect("indexed receiver");
        let start = self.requests().partition_point(|r| owner(r).name() < name);
        self.derived_impls()
            .skip(start)
            .map(move |pair| (pair, owner(pair.1)))
            .take_while(move |(_, decl)| decl.name() == name)
            .filter_map(move |(pair, decl)| (decl == receiver).then_some(pair))
    }

    /// Resolve only a generated occurrence against this lowering's request list.
    pub fn derived_impl(&self, owner: &DefinitionId) -> Option<&DeriveRequest> {
        let slot = self.impl_slot(owner)?.checked_sub(self.authored_count())?;
        self.requests().get(slot)
    }
}

struct Builder<'a> {
    source: &'a SourceFile,
    module: &'a Module,
    cancel: &'a CancellationToken,
    result: SourceDeclarations,
    occurrences: HashMap<(DefinitionId, DefinitionKind, String), u32>,
}

impl Builder<'_> {
    fn implementation_ids(
        &mut self,
        order: Option<&[u32]>,
    ) -> Result<(), DefinitionReferenceError> {
        let result = &mut self.result;
        let count = self
            .module
            .headers
            .impls
            .len()
            .checked_add(result.requests().len())
            .ok_or(DefinitionReferenceError::LimitExceeded)?;
        let end = u32::try_from(count).map_err(|_| DefinitionReferenceError::LimitExceeded)?;
        if order.is_some_and(|slots| slots.len() != count) {
            return Err(DefinitionReferenceError::InvalidContract);
        }
        result
            .implementations
            .try_reserve_exact(count)
            .map_err(|_| DefinitionReferenceError::LimitExceeded)?;
        let mut inverse = Vec::new();
        let mut moved = false;
        if order.is_some() {
            inverse
                .try_reserve_exact(count)
                .map_err(|_| DefinitionReferenceError::LimitExceeded)?;
            inverse.resize(count, end);
        }
        for slot in 0..end {
            check_cancel(self.cancel)?;
            let occurrence = if let Some(order) = order {
                let occurrence = order[slot as usize];
                let previous = inverse
                    .get_mut(occurrence as usize)
                    .ok_or(DefinitionReferenceError::InvalidContract)?;
                if *previous != end {
                    return Err(DefinitionReferenceError::InvalidContract);
                }
                *previous = slot;
                moved |= occurrence != slot;
                occurrence
            } else {
                slot
            };
            let id = result
                .root
                .child(DefinitionKind::Impl, "", occurrence)
                .map_err(|_| DefinitionReferenceError::LimitExceeded)?;
            result.implementations.push(id);
        }
        result.reordered_impls = moved.then_some(inverse);
        Ok(())
    }

    fn generic_params(&mut self, owner: &DefinitionId, params: &[GenericParamId]) {
        let mut position = 0;
        for param in params {
            if self.cancel.check().is_err() {
                break;
            }
            let key = SourceKey::GenericParameter(*param);
            // Inherited parameters keep the identity of their trait/impl declaration.
            if self.result.records.targets.contains_key(&key) {
                continue;
            }
            self.parameter(owner, position, key, *param);
            position += 1;
        }
    }

    fn parameter(
        &mut self,
        owner: &DefinitionId,
        position: usize,
        key: SourceKey,
        id: GenericParamId,
    ) {
        self.insert(
            key,
            SourceDeclarationId::GenericParameter {
                owner: owner.clone(),
                position,
            },
            &self.module.headers.generic_parameter(id).name,
            self.module.generic_parameter_site(id).name_or_full(),
        );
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
        key: impl Into<SourceKey>,
        parent: &DefinitionId,
        kind: DefinitionKind,
        name: &str,
        range: Span,
    ) -> Result<DefinitionId, DefinitionReferenceError> {
        let id = self.identity(parent, kind, name)?;
        self.insert(
            key,
            SourceDeclarationId::Definition(id.clone()),
            name,
            range,
        );
        Ok(id)
    }

    fn insert(
        &mut self,
        key: impl Into<SourceKey>,
        id: SourceDeclarationId,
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
        key: SourceKey,
        id: SourceDeclarationId,
        name: &str,
        range: Span,
    ) {
        let origin = source
            .span(range)
            .expect("declaration range must belong to its retained source");
        self.identities.insert(id.clone(), key);
        self.targets.insert(
            key,
            SourceDeclaration {
                id,
                name: name.into(),
                origin,
            },
        );
    }
}
