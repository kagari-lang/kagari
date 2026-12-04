//! Seal a checked source provider batch before preparing any Rust adapter.

mod defaults;
#[cfg(test)]
mod storage_tests;
#[cfg(test)]
mod tests;

use crate::{
    host::{HostPathAdapter, HostRegistry},
    native::{
        assembly::authoring::{PendingBinding, SealedPreparation},
        binding::NativeResult,
        catalog::{
            DeclarationCatalog,
            source::{check_cancel, check_record_limits, conflict},
        },
        installation::{NativeInstallation, PreparedInstallation},
        module::NativeModule,
        registry::{BindingRegistration, NativeRegistry},
        storage::NativeStorage,
        types::TypeRef,
    },
};
use defaults::{PreparedTarget, TargetOwner};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_types::{
    callable::CallableImplementation,
    declaration::{
        FnDecl, NativeDeclaration, TypeDeclaration, TypeDefKind,
        applications::ApplicationValidator,
        executable::ExecutableModule,
        ownership::owns_inherent_methods,
        path::{HostPathDeclaration, HostPathSegmentDeclaration},
        verify::{type_definition_valid, validate_native_declarations},
    },
    language::{binding::future_declaration, schema::future_shape_valid},
    ty::substitution::TypeTransformError,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    mem, slice,
    sync::Arc,
};

/// Independent Host schema and path registrations for the selected source providers.
///
/// A type entry must match one checked Host declaration, including field order,
/// types, visibility and mutability. The entry adds storage/access policy only.
/// Each manual path has one storage adapter with matching access. Rust payloads
/// and roots are supplied separately to each runtime, not to the installation.
#[derive(Default)]
pub struct HostRegistrations {
    pub types: Vec<TypeDeclaration>,
    pub paths: Vec<(HostPathDeclaration, HostPathAdapter)>,
}

/// Physical storage for checked source Native types, separate from Host schemas.
///
/// Use a `TypeRef` from the checked provider catalog. Each local
/// `NativeStorage` declaration needs one matching descriptor, except the
/// built-in core Future. Language constructors such as String and Range are
/// not storage registration targets.
#[derive(Default)]
pub struct NativeStorageRegistrations {
    pub types: Vec<(TypeRef, NativeStorage)>,
}

/// Additional Runtime facts for the selected checked source providers.
#[derive(Default)]
pub struct SourceRegistrations {
    pub host: HostRegistrations,
    pub storage: NativeStorageRegistrations,
}

impl From<HostRegistrations> for SourceRegistrations {
    fn from(host: HostRegistrations) -> Self {
        Self {
            host,
            storage: NativeStorageRegistrations::default(),
        }
    }
}

impl NativeInstallation {
    /// Seal the complete checked source provider batch and prepare its adapters once.
    ///
    /// `catalog` comes from `DeclarationCatalog::from_checked_source`. Each local
    /// Native signature requires exactly one exact declaration and binding.
    /// Supply the checked signature, Host facts and Native storage separately,
    /// never a replacement declaration or an inherited placement. Runtime validates
    /// the whole batch's semantic facts before invoking any adapter factory.
    /// No installation is returned on error.
    ///
    /// `modules` supplies independently prepared structured Native providers; the
    /// source projection must not claim their definitions. Source provenance and
    /// selection of the provider closure are the caller's responsibility.
    pub fn prepare_checked_source(
        modules: &[NativeModule],
        mut catalog: DeclarationCatalog,
        bindings: impl IntoIterator<Item = (NativeDeclaration, PendingBinding)>,
        registrations: impl Into<SourceRegistrations>,
        cancel: &CancellationToken,
    ) -> NativeResult<Self> {
        check_cancel(cancel)?;
        let SourceRegistrations { host, storage } = registrations.into();
        let mut registry = NativeRegistry::default();
        NativeModule::install_batch(modules, &mut registry)?;
        if registry.catalog.overlaps_module_owners(&catalog) {
            return Err(conflict(
                "conflicting checked source and structured Native owners",
            ));
        }
        let mut evidence = BTreeMap::new();
        seal_native_storage(&catalog, &mut registry, &mut evidence, storage, cancel)?;
        seal_host(&mut catalog, &mut registry, &mut evidence, host, cancel)?;
        let targets = seal_bindings(&mut catalog, &mut evidence, bindings, cancel)?;
        registry.source_validation = Some(catalog.clone());
        catalog = registry.validation_contracts()?;
        validate_contracts(&catalog, &targets, cancel)?;
        registry.metadata = registry.metadata.prepare(&catalog)?;
        let host_types = HostRegistry::new(None).prepare_native_registration(&registry)?;
        let sealed = targets
            .into_iter()
            .map(|target| {
                let (trait_owner, implementation) = match &target.owner {
                    TargetOwner::Module => (None, None),
                    TargetOwner::Trait(owner) => (Some(owner.clone()), None),
                    TargetOwner::Impl(owner) => (None, Some(owner.clone())),
                };
                let dependencies = catalog.source_binding_dependencies(
                    &target.authored,
                    trait_owner,
                    implementation,
                )?;
                Ok((target, dependencies))
            })
            .collect::<NativeResult<Vec<_>>>()?;
        let executable_modules = evidence.into_values().collect::<Vec<_>>();
        for (target, dependencies) in sealed {
            check_cancel(cancel)?;
            let binding = target.binding.prepare(
                &target.authored.function,
                &SealedPreparation::new(&target.preparation, &catalog),
            )?;
            if binding.requirement_owner.as_ref().is_some_and(|id| {
                id != &target.authored.declaration && id != &target.preparation.declaration
            }) {
                return Err(conflict("foreign Native requirement owner"));
            }
            let registration =
                BindingRegistration::new(vec![target.authored], binding, dependencies);
            registry.install(Arc::new(registration))?;
        }
        check_cancel(cancel)?;
        Ok(Self {
            prepared: Arc::new(PreparedInstallation {
                registry,
                host_types,
                executable_modules: executable_modules.into(),
            }),
        })
    }
}

fn seal_bindings(
    catalog: &mut DeclarationCatalog,
    evidence: &mut BTreeMap<ModuleIdentity, ExecutableModule>,
    bindings: impl IntoIterator<Item = (NativeDeclaration, PendingBinding)>,
    cancel: &CancellationToken,
) -> NativeResult<Vec<PreparedTarget>> {
    let checked = mem::take(&mut catalog.declarations);
    let mut seen = BTreeSet::new();
    let mut targets = Vec::new();
    for (authored, binding) in bindings {
        check_cancel(cancel)?;
        let id = authored.declaration.clone();
        let owner = id.module().clone();
        let expected = checked
            .get(&id)
            .filter(|_| seen.insert(id.clone()))
            .ok_or_else(|| conflict("unknown or duplicate checked Native binding target"))?;
        let mut signature = authored.function.clone();
        signature
            .host_policy
            .clone_from(&expected.function.host_policy);
        signature.method_policy = expected.function.method_policy;
        if signature != expected.function {
            return Err(conflict(
                "configured Native binding differs from its checked signature",
            ));
        }
        validate_native_declarations(slice::from_ref(&authored), &owner, cancel)
            .map_err(|error| conflict(format!("invalid authored Native contract: {error:?}")))?;
        let target_owner = check_target(catalog, &authored)?;
        let target = PreparedTarget::new(catalog, authored, binding, target_owner, cancel)?;
        if target.preparation.declaration != id
            && checked.get(&target.preparation.declaration).is_some()
        {
            return Err(conflict(
                "private Native default template conflicts with a checked declaration",
            ));
        }
        executable_module(evidence, &owner)
            .native_declarations
            .push(target.authored.clone());
        catalog.insert_declaration(target.authored.clone())?;
        targets.push(target);
    }
    if checked.len() != seen.len() {
        return Err(conflict("missing binding for a checked Native declaration"));
    }
    Ok(targets)
}

fn check_target(
    catalog: &mut DeclarationCatalog,
    authored: &NativeDeclaration,
) -> NativeResult<TargetOwner> {
    let id = &authored.declaration;
    let name = id
        .name()
        .ok_or_else(|| conflict("missing Native target name"))?;
    let parent = id
        .parent()
        .ok_or_else(|| conflict("missing Native target owner"))?;
    let name_matches = |method: &&mut FnDecl| method.name == name;
    let update = |method: &mut FnDecl| -> NativeResult<()> {
        if method.implementation != CallableImplementation::Native(id.clone()) {
            return Err(conflict("target is not a local authored Native method"));
        }
        method
            .host_policy
            .clone_from(&authored.function.host_policy);
        method.method_policy = authored.function.method_policy;
        Ok(())
    };
    match (id.kind(), parent.kind()) {
        (Some(DefinitionKind::Function), None) => Ok(TargetOwner::Module),
        (Some(DefinitionKind::Method), Some(DefinitionKind::Trait)) => {
            let mut contract = catalog
                .traits
                .get(parent)
                .cloned()
                .ok_or_else(|| conflict("missing checked Native default trait"))?;
            let method = contract
                .methods
                .iter_mut()
                .find(name_matches)
                .ok_or_else(|| conflict("missing checked Native default method"))?;
            update(method)?;
            Arc::make_mut(&mut catalog.traits).insert(parent.clone(), contract);
            Ok(TargetOwner::Trait(parent.clone()))
        }
        (Some(DefinitionKind::Method), Some(DefinitionKind::Impl)) => {
            let mut implementation = catalog
                .implementations
                .get(parent)
                .cloned()
                .ok_or_else(|| conflict("missing checked Native method impl"))?;
            if implementation.trait_type.is_none()
                && !owns_inherent_methods(
                    id.module(),
                    &implementation.for_type,
                    catalog
                        .receiver_owners(None)?
                        .owner(&implementation.for_type),
                )
            {
                return Err(conflict(
                    "inherent Native method is outside its receiver owner",
                ));
            }
            let method = implementation
                .methods
                .iter_mut()
                .find(name_matches)
                .ok_or_else(|| conflict("missing checked explicit Native method"))?;
            update(method)?;
            Arc::make_mut(&mut catalog.implementations).insert(parent.clone(), implementation);
            Ok(TargetOwner::Impl(parent.clone()))
        }
        _ => Err(conflict("invalid checked source Native target owner")),
    }
}

fn validate_contracts(
    catalog: &DeclarationCatalog,
    targets: &[PreparedTarget],
    cancel: &CancellationToken,
) -> NativeResult<()> {
    let applications = ApplicationValidator::new(
        cancel,
        |id| catalog.traits.get(id),
        |id| {
            catalog
                .types
                .get(id)
                .map(|ty| (ty.kind, ty.generic_params.len()))
        },
    )
    .for_registration(&|_, _, _| false);
    for declaration in targets.iter().map(|target| &target.preparation) {
        let result = (|| {
            applications.function(&declaration.function)?;
            applications.types(declaration.concrete_result.iter())?;
            for required in &declaration.callable_requirements {
                applications.validate_type(&required.receiver)?;
                applications.trait_application(&required.interface)?;
                applications.types(&required.arguments)?;
            }
            Ok::<_, TypeTransformError>(())
        })();
        result.map_err(|error| conflict(format!("invalid Native type application: {error:?}")))?;
    }
    catalog.validate_paths()?;
    catalog.validate_callable_contracts_with(
        targets
            .iter()
            .filter(|target| matches!(target.owner, TargetOwner::Trait(_)))
            .map(|target| &target.preparation),
        cancel,
    )?;
    check_cancel(cancel)
}

fn seal_native_storage(
    catalog: &DeclarationCatalog,
    registry: &mut NativeRegistry,
    evidence: &mut BTreeMap<ModuleIdentity, ExecutableModule>,
    registrations: NativeStorageRegistrations,
    cancel: &CancellationToken,
) -> NativeResult<()> {
    let future = future_declaration();
    let mut expected = BTreeSet::new();
    for (id, ty) in catalog.types.iter() {
        check_cancel(cancel)?;
        if &future == id {
            if !future_shape_valid(id, ty) {
                return Err(conflict("invalid checked core Future declaration"));
            }
        } else if matches!(ty.kind, TypeDefKind::NativeStorage(_)) {
            let owner = id.module();
            if catalog.authored_origin(owner).is_none() {
                expected.insert(id.clone());
            }
        }
    }
    for (target, storage) in registrations.types {
        check_cancel(cancel)?;
        let id = target.id();
        let target = TypeDeclaration {
            declaration: id.clone(),
            definition: target.declaration.as_ref().clone(),
        };
        if !expected.remove(&id)
            || registry.storage.contains_key(&id)
            || registry.catalog.types.get(&id).is_some()
        {
            return Err(conflict(
                "unknown or duplicate checked Native storage target",
            ));
        }
        let checked = catalog.types.get(&id).expect("checked Native storage type");
        if &target.definition != checked
            || checked.kind != TypeDefKind::NativeStorage(storage.layout())
            || !checked.fields.is_empty()
        {
            return Err(conflict(
                "Native storage differs from its checked source declaration",
            ));
        }
        if let Some(schema) = storage.managed_schema() {
            schema.check_parameter_fields(checked.generic_params.len())?;
        }
        let owner = id.module();
        registry
            .catalog
            .insert_type(id.clone(), target.definition.clone())?;
        registry.storage.insert(id.clone(), storage);
        executable_module(evidence, owner)
            .native_storage
            .push(target);
    }
    if !expected.is_empty() {
        return Err(conflict("missing storage for a checked source Native type"));
    }
    Ok(())
}

fn seal_host(
    catalog: &mut DeclarationCatalog,
    registry: &mut NativeRegistry,
    evidence: &mut BTreeMap<ModuleIdentity, ExecutableModule>,
    host: HostRegistrations,
    cancel: &CancellationToken,
) -> NativeResult<()> {
    let mut expected = catalog
        .types
        .iter()
        .filter_map(|(id, ty)| matches!(ty.kind, TypeDefKind::Host(_)).then_some(id.clone()))
        .collect::<BTreeSet<_>>();
    for schema in host.types {
        check_record_limits(&schema, cancel)?;
        let id = &schema.declaration;
        let owner = id.module();
        if !expected.remove(id) || registry.catalog.types.get(id).is_some() {
            return Err(conflict("unknown or duplicate Host type registration"));
        }
        let mut shape = schema.definition.clone();
        let checked = catalog.types.get(id).expect("checked Host type");
        shape.kind = checked.kind;
        for field in &mut shape.fields {
            field.host_policy = None;
        }
        if !matches!(schema.definition.kind, TypeDefKind::Host(_))
            || &shape != checked
            || !type_definition_valid(&schema.definition, id, cancel)
        {
            return Err(conflict(
                "Host schema differs from its checked source declaration",
            ));
        }
        Arc::make_mut(&mut catalog.types).insert(id.clone(), schema.definition.clone());
        registry
            .catalog
            .insert_type(id.clone(), schema.definition.clone())?;
        executable_module(evidence, owner).host_schemas.push(schema);
    }
    if !expected.is_empty() {
        return Err(conflict(
            "missing Host schema for a checked source declaration",
        ));
    }
    for (path, adapter) in host.paths {
        check_record_limits(&path, cancel)?;
        let owner = path.root.module();
        let module = evidence
            .get_mut(owner)
            .filter(|module| {
                module
                    .host_schemas
                    .iter()
                    .any(|schema| schema.declaration == path.root)
            })
            .ok_or_else(|| conflict("manual path lacks a local Host schema"))?;
        if module.host_paths.iter().any(|registered| {
            registered == &path
                || registered.root == path.root
                    && registered.segments == path.segments
                    && path
                        .segments
                        .iter()
                        .all(|segment| matches!(segment, HostPathSegmentDeclaration::Field(_)))
        }) {
            return Err(conflict("duplicate or ambiguous Host path registration"));
        }
        adapter.check_access(path.access)?;
        append_path(&mut catalog.paths, &path);
        append_path(&mut registry.catalog.paths, &path);
        registry
            .path_bindings
            .entry(path.root.clone())
            .or_default()
            .push(adapter);
        module.host_paths.push(path);
    }
    Ok(())
}

fn append_path(
    catalog: &mut Arc<BTreeMap<DefinitionId, Vec<HostPathDeclaration>>>,
    path: &HostPathDeclaration,
) {
    Arc::make_mut(catalog)
        .entry(path.root.clone())
        .or_default()
        .push(path.clone());
}

fn executable_module<'a>(
    evidence: &'a mut BTreeMap<ModuleIdentity, ExecutableModule>,
    owner: &ModuleIdentity,
) -> &'a mut ExecutableModule {
    evidence
        .entry(owner.clone())
        .or_insert_with(|| ExecutableModule {
            identity: owner.clone(),
            native_declarations: vec![],
            native_storage: vec![],
            host_schemas: vec![],
            host_paths: vec![],
        })
}
