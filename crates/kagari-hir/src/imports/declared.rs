//! Authored declaration inventory shared by the import graph and semantic analysis.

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
    implementations: HashMap<ImplId, DefinitionId>,
    reordered_impls: Option<Vec<ImplId>>,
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
    AssociatedType(TypeRefId),
    AssociatedConst(TypeRefId),
}

impl From<SourceItem> for SourceKey {
    fn from(value: SourceItem) -> Self {
        Self::Item(value)
    }
}

impl SourceDeclarations {
    /// Collects authored identities before import and signature resolution.
    pub(crate) fn collect(
        lowered: &LoweredModule,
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
                implementations: HashMap::default(),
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
                | FunctionKind::TraitMethod
                | FunctionKind::ImplMethod => continue,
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
        if impl_order.is_some_and(|order| order.len() != module.headers.impls.len()) {
            return Err(DefinitionReferenceError::InvalidContract);
        }
        for (slot, item) in module.headers.impls.iter().enumerate() {
            check_cancel(cancel)?;
            let owner = if let Some(order) = impl_order {
                let occurrence = order[slot];

                let members = &mut builder.result.members;
                if occurrence as usize >= order.len()
                    || members
                        .member(&root, DefinitionKind::Impl, "", occurrence)
                        .is_some()
                {
                    return Err(DefinitionReferenceError::InvalidContract);
                }
                if occurrence as usize != slot || builder.result.reordered_impls.is_some() {
                    let inverse = builder
                        .result
                        .reordered_impls
                        .get_or_insert_with(|| (0..order.len()).map(ImplId::new).collect());
                    inverse[occurrence as usize] = item.id;
                }
                members.insert(&root, DefinitionKind::Impl, "", occurrence)?
            } else {
                builder.identity(&root, DefinitionKind::Impl, "")?
            };
            builder
                .result
                .implementations
                .insert(item.id, owner.clone());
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
                builder
                    .result
                    .implementations
                    .get(&item.id)
                    .cloned()
                    .map(|owner| {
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
                builder
                    .result
                    .implementations
                    .get(&item.id)
                    .cloned()
                    .map(|owner| {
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

    /// Finds an authored member under its canonical owner and occurrence.
    pub fn member(
        &self,
        parent: &DefinitionId,
        kind: DefinitionKind,
        name: &str,
        occurrence: u32,
    ) -> Option<&DefinitionId> {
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

    /// Resolve the installed occurrence against this specific source arena.
    pub fn impl_target(&self, owner: &DefinitionId) -> Option<ImplId> {
        let index = owner.occurrence()? as usize;
        if index >= self.implementations.len() {
            return None;
        }
        let id = self
            .reordered_impls
            .as_ref()
            .map_or_else(|| ImplId::new(index), |order| order[index]);
        (self.impl_identity(id) == Some(owner)).then_some(id)
    }

    pub fn impl_identity(&self, id: ImplId) -> Option<&DefinitionId> {
        self.implementations.get(&id)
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
            let param_id = param;
            let param = self.module.headers.generic_parameter(*param_id);
            self.insert(
                key,
                SourceDeclarationId::GenericParameter {
                    owner: owner.clone(),
                    position,
                },
                &param.name,
                self.module.generic_parameter_site(*param_id).name_or_full(),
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
