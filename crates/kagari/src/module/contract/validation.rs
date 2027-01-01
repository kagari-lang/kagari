//! Validate SDK registration invariants before rendering foreign records.
//! Checked source admission separately matches the resulting declarations.

use super::invalid;
use crate::{
    Result,
    module::{
        ProviderSpec, check_name, child, owner,
        resolve::{TypeUse, Types},
    },
};
use kagari_base::{
    cancellation::CancellationToken,
    identifier::is_package_alias,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::{
    declarations::{
        NativeDeclaration, TypeDeclaration, TypeDefKind,
        callable::CallableImplementation,
        collection::CollectionDemand,
        host::{HostPassingStyle, HostTypeOwnership, host_value_function},
        native::{NativeStorageLayout, snapshot_getter},
        reference::ReferenceAccess,
        verify::{type_definition_valid, validate_native_declarations},
    },
    decode_limits::{MAX_MODULES, MAX_NESTED_RECORDS},
};
use kagari_types::{
    language::binding,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
    visibility::Visibility,
};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn check(
    specs: &[ProviderSpec],
    demands: &[CollectionDemand],
    cancel: &CancellationToken,
) -> Result<()> {
    cancel.check()?;
    if specs.is_empty()
        || specs.len() > MAX_MODULES
        || !specs
            .windows(2)
            .all(|pair| pair[0].executable.identity < pair[1].executable.identity)
    {
        return Err(invalid("missing, unordered or duplicate provider module"));
    }
    let mut fields = BTreeMap::new();
    for demand in demands {
        cancel.check()?;
        let key = (&demand.owner, demand.field.as_str());
        if fields.len() >= MAX_NESTED_RECORDS
            || fields
                .last_key_value()
                .is_some_and(|(prev, _)| *prev >= key)
        {
            return Err(invalid("invalid collection adapter order or count"));
        }
        fields.insert(key, demand);
    }

    let mut members = BTreeMap::<ModuleIdentity, BTreeSet<&str>>::new();
    let mut types = Types::default();
    for spec in specs {
        cancel.check()?;
        let module = &spec.executable;
        let id = &module.identity;
        id.validate_source().map_err(invalid)?;
        if !is_package_alias(id.package().as_str()) {
            return Err(invalid("invalid provider package identity"));
        }
        owner(id.package().as_str())?;
        for (i, segment) in id.segments().enumerate() {
            members
                .entry(id.prefix(i).expect("module prefix"))
                .or_default()
                .insert(segment);
        }
        members.entry(id.clone()).or_default();
        if members.len() > MAX_MODULES {
            return Err(invalid("module tree limit exceeded"));
        }
        for group in [&module.native_storage, &module.host_schemas, &spec.records] {
            if !group
                .windows(2)
                .all(|pair| pair[0].declaration < pair[1].declaration)
            {
                return Err(invalid("unordered provider types"));
            }
            types.index(group);
        }
    }
    for spec in specs {
        cancel.check()?;
        let module = &spec.executable;
        let names = members.get_mut(&module.identity).expect("indexed provider");
        let items = module.native_storage.len()
            + module.host_schemas.len()
            + module.native_declarations.len()
            + module.host_fields.len();
        if items > MAX_NESTED_RECORDS || spec.records.len() > MAX_NESTED_RECORDS {
            return Err(invalid("provider declaration limit exceeded"));
        }
        module.validate_host_fields(cancel).map_err(invalid)?;
        if !module
            .host_schemas
            .iter()
            .flat_map(|schema| {
                schema
                    .definition
                    .fields
                    .iter()
                    .map(|field| (&schema.declaration, Some(field.name.as_str())))
            })
            .eq(module
                .host_fields
                .iter()
                .map(|field| (field.owner(), field.field().name())))
        {
            return Err(invalid("missing or unordered Host field binding"));
        }
        for item in module
            .native_storage
            .iter()
            .chain(&module.host_schemas)
            .chain(&spec.records)
        {
            cancel.check()?;
            let def = &item.definition;
            check_name(&def.name)?;
            if !names.insert(&def.name)
                || item.declaration.module() != &module.identity
                || !type_definition_valid(def, &item.declaration, cancel)
                || !def.generic_params.is_empty()
                || !def.bounds.is_empty()
            {
                return Err(invalid("invalid or conflicting provider type"));
            }
            for field in &def.fields {
                check_name(&field.name)?;
                if field.visibility != Visibility::Public {
                    return Err(invalid("nonpublic provider field"));
                }
                if let Some(demand) = fields.remove(&(&item.declaration, field.name.as_str())) {
                    if !matches!(def.kind, TypeDefKind::Struct | TypeDefKind::ValueStruct)
                        || demand.collection != field.ty
                    {
                        return Err(invalid("adapter does not match its record field"));
                    }
                    types.validate(&demand.entries, TypeUse::Value)?;
                } else {
                    types.validate(&field.ty, TypeUse::Value)?;
                }
            }
            for variant in &def.variants {
                check_name(&variant.name)?;
                for ty in &variant.payload {
                    types.validate(ty, TypeUse::Value)?;
                }
            }
        }
        if module.host_schemas.iter().any(|item| {
            !matches!(item.definition.kind,
            TypeDefKind::Host(policy) if policy.ownership == HostTypeOwnership::HostRoot)
        }) || spec.records.iter().any(|item| {
            !matches!(
                item.definition.kind,
                TypeDefKind::Struct | TypeDefKind::ValueStruct | TypeDefKind::Enum
            )
        }) {
            return Err(invalid("unexpected Host or Value schema"));
        }
        functions(spec, names, &types, cancel)?;
    }
    if !fields.is_empty() {
        return Err(invalid("collection adapter has no record field"));
    }
    cancel.check()?;
    Ok(())
}

fn storage(spec: &ProviderSpec, cancel: &CancellationToken) -> Result<BTreeSet<usize>> {
    let module = &spec.executable;
    let mut projections = BTreeSet::new();
    for TypeDeclaration {
        declaration,
        definition,
    } in &module.native_storage
    {
        if definition.kind != TypeDefKind::NativeStorage(NativeStorageLayout::Opaque)
            || !definition.fields.is_empty()
        {
            return Err(invalid("expected opaque Native storage"));
        }
        if let Some(fields) = spec.snapshots.get(&definition.name) {
            for (name, index) in fields {
                cancel.check()?;
                check_name(name)?;
                let getter = module
                    .native_declarations
                    .get(*index)
                    .ok_or_else(|| invalid("missing snapshot getter"))?;
                let signature = &getter.function.signature;
                if signature.name != snapshot_getter(name)
                    || signature.params.len() != 1
                    || getter.function.method_policy.receiver_access
                        != Some(ReferenceAccess::Shared)
                    || !matches!(signature.params[0].ty.kind(), TyKind::NativeObject(n) if n.declaration == *declaration)
                {
                    return Err(invalid("snapshot getter has an incompatible signature"));
                }
                projections.insert(*index);
            }
        }
    }
    Ok(projections)
}

fn functions<'a>(
    spec: &'a ProviderSpec,
    names: &mut BTreeSet<&'a str>,
    types: &Types,
    cancel: &CancellationToken,
) -> Result<()> {
    let module = &spec.executable;
    let projections = storage(spec, cancel)?;
    validate_native_declarations(&module.native_declarations, &module.identity, cancel)
        .map_err(|_| invalid("invalid Native declarations"))?;
    let root = DefinitionId::root(module.identity.clone()).map_err(invalid)?;
    let mut previous = None;
    let mut groups = BTreeMap::new();
    let mut indices = BTreeSet::new();
    for (ordinal, item) in module.native_declarations.iter().enumerate() {
        cancel.check()?;
        let signature = &item.function.signature;
        check_name(&signature.name)?;
        if item.function.implementation != CallableImplementation::Native(item.declaration.clone())
            || !signature.generic_params.is_empty()
            || !signature.bounds.is_empty()
            || !item.callable_requirements.is_empty()
            || item.concrete_result.is_some()
        {
            return Err(invalid("expected a closed Native binding"));
        }
        // Explicit Host bindings can declare narrower effects. A function
        // parameter with a Host policy selects the retained context adapter.
        if item.function.host_policy.is_some()
            && signature
                .params
                .iter()
                .any(|param| matches!(param.ty.kind(), TyKind::Function { .. }))
            && !host_value_function(item, |id| types.is_native_storage(id))
        {
            return Err(invalid("invalid retained Host callback"));
        }
        let receiver = if item.declaration.kind() == Some(DefinitionKind::Method) {
            Some(receiver(spec, item)?)
        } else {
            if !names.insert(&signature.name) {
                return Err(invalid("conflicting provider function"));
            }
            None
        };
        let mut index = false;
        let expected = if let Some(name) = receiver {
            let occurrence = item
                .declaration
                .parent()
                .and_then(DefinitionId::occurrence)
                .ok_or_else(|| invalid("missing method owner"))?;
            index = spec.index_impls.contains(&occurrence);
            if index
                && (!indices.insert(occurrence)
                    || signature.name != "index"
                    || signature.params.len() != 2
                    || signature.params[1].ty != Ty::builtin(BuiltinType::U64)
                    || item.function.method_policy.receiver_access != Some(ReferenceAccess::Shared))
            {
                return Err(invalid("invalid Index implementation"));
            }
            let next = groups.len() as u32;
            let ordinal = *groups.entry((name, index)).or_insert(next);
            let owner = root
                .child(DefinitionKind::Impl, "", ordinal)
                .map_err(invalid)?;
            child(&owner, DefinitionKind::Method, &signature.name)?
        } else {
            child(&root, DefinitionKind::Function, &signature.name)?
        };
        let key = (receiver, index, signature.name.as_str());
        if item.declaration != expected || previous.is_some_and(|prev| prev >= key) {
            return Err(invalid("invalid provider function identity or order"));
        }
        previous = Some(key);
        let (result, usage) = match signature.return_type.kind() {
            TyKind::NativeObject(future)
                if future.declaration == binding::future_declaration()
                    && receiver.is_none()
                    && future.associated_types.is_empty() =>
            {
                let output = future
                    .single_argument()
                    .ok_or_else(|| invalid("invalid Future result"))?;
                (output, TypeUse::Value)
            }
            _ if index || projections.contains(&ordinal) => {
                (&signature.return_type, TypeUse::Value)
            }
            _ => (&signature.return_type, TypeUse::Signature),
        };
        for (position, parameter) in signature.params.iter().enumerate() {
            if parameter.mutable {
                return Err(invalid("mutable provider parameter"));
            }
            if receiver.is_none() || position != 0 {
                check_name(&parameter.name)?;
            }
            types.validate(&parameter.ty, usage)?;
        }
        types.validate(result, usage)?;
    }
    if indices != spec.index_impls {
        return Err(invalid("unclaimed Index implementation"));
    }
    Ok(())
}

fn receiver<'a>(spec: &ProviderSpec, item: &'a NativeDeclaration) -> Result<&'a str> {
    let function = &item.function;
    let first = function
        .signature
        .params
        .first()
        .filter(|p| p.name == "self")
        .ok_or_else(|| invalid("missing method receiver"))?;
    let id = match (
        first.ty.kind(),
        function.method_policy.receiver_access,
        &function.host_policy,
    ) {
        (TyKind::NativeObject(ty), Some(access), None) => {
            if access != ReferenceAccess::Shared
                && ty
                    .declaration
                    .name()
                    .is_some_and(|name| spec.snapshots.contains_key(name))
            {
                return Err(invalid("exclusive access to a snapshot"));
            }
            &ty.declaration
        }
        (TyKind::Host(id), None, Some(policy))
            if matches!(
                policy.passing.first(),
                Some(HostPassingStyle::SharedBorrow | HostPassingStyle::UniqueBorrow)
            ) =>
        {
            &id.declaration
        }
        _ => return Err(invalid("invalid receiver loan")),
    };
    id.name()
        .filter(|_| id.module() == &spec.executable.identity)
        .ok_or_else(|| invalid("foreign receiver"))
}
