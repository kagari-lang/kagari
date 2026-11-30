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
            import::CatalogImports,
            source::{adopt, check_cancel, conflict},
        },
        installation::{NativeInstallation, PreparedInstallation},
        module::NativeModule,
        registry::{BindingRegistration, NativeRegistry},
        storage::NativeStorage,
        types::{TypeRef, same_definition},
    },
};
use defaults::{PreparedTarget, TargetOwner};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity, map::DefinitionMap, metadata::DefinitionMetadata,
        table::DefinitionTable,
    },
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
    pub types: Vec<DefinitionMetadata<TypeDeclaration>>,
    pub paths: Vec<(DefinitionMetadata<HostPathDeclaration>, HostPathAdapter)>,
}

/// Physical storage for checked source Native types, separate from Host schemas.
///
/// Use a scoped `TypeRef` from the checked provider catalog. Each local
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
    /// Native signature requires exactly one scoped declaration and binding.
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
        catalog: DeclarationCatalog,
        bindings: impl IntoIterator<Item = (DefinitionMetadata<NativeDeclaration>, PendingBinding)>,
        registrations: impl Into<SourceRegistrations>,
        cancel: &CancellationToken,
    ) -> NativeResult<Self> {
        check_cancel(cancel)?;
        let SourceRegistrations { host, storage } = registrations.into();
        let mut registry = NativeRegistry::default();
        NativeModule::install_batch(modules, &mut registry)?;
        let mut imports = CatalogImports::new(registry.catalog.definition_context().clone());
        let mut catalog = imports.import(&catalog)?;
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
        let host_types = HostRegistry::new(registry.catalog.definition_context().clone(), None)
            .prepare_native_registration(&registry)?;
        let definitions = catalog.definitions();
        let sealed = targets
            .into_iter()
            .map(|target| {
                let (trait_owner, implementation) = match target.owner {
                    TargetOwner::Module => (None, None),
                    TargetOwner::Trait(owner) => (Some(owner), None),
                    TargetOwner::Impl(owner) => (None, Some(owner)),
                };
                let dependencies = catalog.source_binding_dependencies(
                    &target.authored,
                    trait_owner,
                    implementation,
                )?;
                let preparation = DefinitionMetadata::checked(
                    definitions.clone(),
                    target.preparation.clone(),
                    cancel,
                )
                .map_err(conflict)?;
                Ok((target, preparation, dependencies))
            })
            .collect::<NativeResult<Vec<_>>>()?;
        let executable_modules = evidence
            .into_values()
            .map(|module| {
                DefinitionMetadata::checked(definitions.clone(), module, cancel).map_err(conflict)
            })
            .collect::<NativeResult<Vec<_>>>()?;
        for (target, preparation, dependencies) in sealed {
            check_cancel(cancel)?;
            let binding = target.binding.prepare(
                &target.authored.function,
                &SealedPreparation::new(&preparation, &catalog),
            )?;
            if binding
                .requirement_owner
                .as_ref()
                .is_some_and(|(id, scope)| {
                    !same_definition(*id, scope, target.authored.declaration, &definitions)
                        && !same_definition(
                            *id,
                            scope,
                            target.preparation.declaration,
                            &definitions,
                        )
                })
            {
                return Err(conflict("foreign Native requirement owner"));
            }
            let registration =
                BindingRegistration::checked(vec![target.authored], binding, dependencies)?;
            registry.install(Arc::new(registration), &mut imports)?;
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
    bindings: impl IntoIterator<Item = (DefinitionMetadata<NativeDeclaration>, PendingBinding)>,
    cancel: &CancellationToken,
) -> NativeResult<Vec<PreparedTarget>> {
    let context = catalog.definition_context().clone();
    let checked = mem::replace(
        &mut catalog.declarations,
        Arc::new(DefinitionMap::new(context)),
    );
    let mut seen = BTreeSet::new();
    let mut targets = Vec::new();
    for (metadata, binding) in bindings {
        check_cancel(cancel)?;
        let authored = metadata
            .import_into(catalog.definition_context(), cancel)
            .map_err(conflict)?
            .into_records();
        let id = authored.declaration;
        let declarations = catalog.definitions();
        let owner = declarations.resolve(id).map_err(conflict)?.module().clone();
        let expected = checked
            .get_id(id)
            .filter(|_| seen.insert(id))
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
        validate_native_declarations(slice::from_ref(&authored), &owner, &declarations, cancel)
            .map_err(|error| conflict(format!("invalid authored Native contract: {error:?}")))?;
        let target_owner = check_target(catalog, &authored, &declarations)?;
        let target = PreparedTarget::new(catalog, authored, binding, target_owner, cancel)?;
        if target.preparation.declaration != id
            && checked.get_id(target.preparation.declaration).is_some()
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
    definitions: &DefinitionTable,
) -> NativeResult<TargetOwner> {
    let id = authored.declaration;
    let view = definitions.resolve(id).map_err(conflict)?;
    let part = view
        .last()
        .ok_or_else(|| conflict("missing Native target name"))?;
    let parent = definitions
        .parent(id)
        .map_err(conflict)?
        .ok_or_else(|| conflict("missing Native target owner"))?;
    let parent_view = definitions.resolve(parent).map_err(conflict)?;
    let name_matches = |method: &&mut FnDecl| method.name == part.name;
    let update = |method: &mut FnDecl| -> NativeResult<()> {
        if method.implementation != CallableImplementation::Native(id) {
            return Err(conflict("target is not a local authored Native method"));
        }
        method
            .host_policy
            .clone_from(&authored.function.host_policy);
        method.method_policy = authored.function.method_policy;
        Ok(())
    };
    match (part.kind, parent_view.last().map(|segment| segment.kind)) {
        (DefinitionKind::Function, None) => Ok(TargetOwner::Module),
        (DefinitionKind::Method, Some(DefinitionKind::Trait)) => {
            let mut contract = catalog
                .traits
                .get_id(parent)
                .cloned()
                .ok_or_else(|| conflict("missing checked Native default trait"))?;
            let method = contract
                .methods
                .iter_mut()
                .find(name_matches)
                .ok_or_else(|| conflict("missing checked Native default method"))?;
            update(method)?;
            Arc::make_mut(&mut catalog.traits)
                .insert_id(parent, contract)
                .map_err(conflict)?;
            Ok(TargetOwner::Trait(parent))
        }
        (DefinitionKind::Method, Some(DefinitionKind::Impl)) => {
            let mut implementation = catalog
                .implementations
                .get_id(parent)
                .cloned()
                .ok_or_else(|| conflict("missing checked Native method impl"))?;
            if implementation.trait_type.is_none()
                && !owns_inherent_methods(
                    view.module(),
                    &implementation.for_type,
                    catalog
                        .receiver_owners(None)?
                        .owner(&implementation.for_type, definitions),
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
            Arc::make_mut(&mut catalog.implementations)
                .insert_id(parent, implementation)
                .map_err(conflict)?;
            Ok(TargetOwner::Impl(parent))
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
        |id| catalog.traits.get_id(*id),
        |id| {
            catalog
                .types
                .get_id(*id)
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
    let context = catalog.definition_context();
    let definitions = catalog.definitions();
    let future = definitions.lookup(&future_declaration());
    let mut expected = BTreeSet::new();
    for (id, ty) in catalog.types.entries() {
        check_cancel(cancel)?;
        if future == Some(id) {
            if !future_shape_valid(id, ty, &definitions) {
                return Err(conflict("invalid checked core Future declaration"));
            }
        } else if matches!(ty.kind, TypeDefKind::NativeStorage(_)) {
            let owner = definitions.resolve(id).map_err(conflict)?.module();
            if catalog.authored_origin(owner).is_none() {
                expected.insert(id);
            }
        }
    }
    for (target, storage) in registrations.types {
        check_cancel(cancel)?;
        let target = adopt(
            TypeDeclaration {
                declaration: target.id(),
                definition: target.declaration.as_ref().clone(),
            },
            target.definitions(),
            context,
            cancel,
        )?;
        let id = target.declaration;
        if !expected.remove(&id)
            || registry.storage.get_id(id).is_some()
            || registry.catalog.types.get_id(id).is_some()
        {
            return Err(conflict(
                "unknown or duplicate checked Native storage target",
            ));
        }
        let checked = catalog
            .types
            .get_id(id)
            .expect("checked Native storage type");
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
        let owner = definitions.resolve(id).map_err(conflict)?.module();
        registry
            .catalog
            .insert_type(id, target.definition.clone())?;
        registry.storage.insert_id(id, storage).map_err(conflict)?;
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
    let context = catalog.definition_context().clone();
    let mut expected = catalog
        .types
        .entries()
        .filter_map(|(id, ty)| matches!(ty.kind, TypeDefKind::Host(_)).then_some(id))
        .collect::<BTreeSet<_>>();
    for schema in host.types {
        check_cancel(cancel)?;
        let schema = schema
            .import_into(&context, cancel)
            .map_err(conflict)?
            .into_records();
        let id = schema.declaration;
        let definitions = catalog.definitions();
        let owner = definitions.resolve(id).map_err(conflict)?.module();
        if !expected.remove(&id) || registry.catalog.types.get_id(id).is_some() {
            return Err(conflict("unknown or duplicate Host type registration"));
        }
        let mut shape = schema.definition.clone();
        let checked = catalog.types.get_id(id).expect("checked Host type");
        shape.kind = checked.kind;
        for field in &mut shape.fields {
            field.host_policy = None;
        }
        if !matches!(schema.definition.kind, TypeDefKind::Host(_))
            || &shape != checked
            || !type_definition_valid(&schema.definition, id, cancel, &definitions)
        {
            return Err(conflict(
                "Host schema differs from its checked source declaration",
            ));
        }
        Arc::make_mut(&mut catalog.types)
            .insert_id(id, schema.definition.clone())
            .map_err(conflict)?;
        registry
            .catalog
            .insert_type(id, schema.definition.clone())?;
        executable_module(evidence, owner).host_schemas.push(schema);
    }
    if !expected.is_empty() {
        return Err(conflict(
            "missing Host schema for a checked source declaration",
        ));
    }
    for (path, adapter) in host.paths {
        check_cancel(cancel)?;
        let path = adopt(path.records().clone(), path.definitions(), &context, cancel)?;
        let definitions = catalog.definitions();
        let owner = definitions.resolve(path.root).map_err(conflict)?.module();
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
        append_path(&mut catalog.paths, &path)?;
        append_path(&mut registry.catalog.paths, &path)?;
        let mut adapters = registry
            .path_bindings
            .get_id(path.root)
            .cloned()
            .unwrap_or_default();
        adapters.push(adapter);
        registry
            .path_bindings
            .insert_id(path.root, adapters)
            .map_err(conflict)?;
        module.host_paths.push(path);
    }
    Ok(())
}

fn append_path(
    catalog: &mut Arc<DefinitionMap<Vec<HostPathDeclaration>>>,
    path: &HostPathDeclaration,
) -> NativeResult<()> {
    let entries = Arc::make_mut(catalog);
    let mut paths = entries.get_id(path.root).cloned().unwrap_or_default();
    paths.push(path.clone());
    entries.insert_id(path.root, paths).map_err(conflict)?;
    Ok(())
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
