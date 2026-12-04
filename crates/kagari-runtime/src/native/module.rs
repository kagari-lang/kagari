//! Checked declarations and local Rust entries form one installable module.
#[cfg(test)]
mod tests;
use crate::{
    Runtime,
    error::RuntimeError,
    host::HostPathAdapter,
    native::{
        binding::{NativeBinding, NativeResult},
        catalog::DeclarationCatalog,
        registry::{BindingRegistration, NativeRegistry},
        storage::NativeStorage,
    },
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_types::{
    callable::CallableImplementation,
    declaration::{TraitDef, TypeDefKind, module::ModuleDecl, path::HostPathDeclaration},
    language::binding::future_declaration,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    iter, slice,
    sync::Arc,
};

#[derive(Debug, Clone)]
pub struct NativeModule {
    declaration: Arc<ModuleDecl>,
    bindings: Arc<[Arc<BindingRegistration>]>,
    owned: DeclarationCatalog,
    catalog: DeclarationCatalog,
    installed_required: DeclarationCatalog,
    authored_required: Option<DeclarationCatalog>,
    required_source_traits: Arc<BTreeSet<DefinitionId>>,
    // An explicit pin also constrains that owner if loaded without this importer.
    // Inferred uses constrain only programs containing the importing provider.
    explicit_owner_pins: Arc<BTreeSet<DefinitionId>>,
    pub(super) authored_seed: Option<DeclarationCatalog>,
    storage: Arc<BTreeMap<DefinitionId, NativeStorage>>,
    path_bindings: Arc<BTreeMap<DefinitionId, Vec<HostPathAdapter>>>,
}

impl NativeModule {
    pub(crate) fn checked(
        declaration: ModuleDecl,
        bindings: Vec<(DefinitionId, NativeBinding)>,
        storage: BTreeMap<DefinitionId, NativeStorage>,
        path_bindings: Vec<(HostPathDeclaration, HostPathAdapter)>,
        explicit_owner_pins: BTreeSet<DefinitionId>,
        providers: &DeclarationCatalog,
    ) -> NativeResult<Self> {
        declaration
            .declared_definitions(&CancellationToken::default())
            .map_err(|error| RuntimeError::metadata_conflict(error.to_string()))?;
        providers.validate_module_shape(&declaration)?;

        let mut owned = DeclarationCatalog::declared([&declaration])?;
        let mut path_bindings = path_bindings;
        let mut indexed_paths = BTreeMap::new();
        for (root, paths) in owned.paths.iter() {
            let mut adapters = Vec::with_capacity(paths.len());
            for path in paths {
                let Some(index) = path_bindings.iter().position(|(bound, _)| bound == path) else {
                    return Err(RuntimeError::metadata_conflict(
                        "missing manual path binding",
                    ));
                };
                let (_, adapter) = path_bindings.remove(index);
                adapter.check_access(path.access)?;
                adapters.push(adapter);
            }
            indexed_paths.insert(root.clone(), adapters);
        }
        if !path_bindings.is_empty() {
            return Err(RuntimeError::metadata_conflict(
                "unknown or duplicate manual path binding",
            ));
        }
        owned.copy_rust_types(providers)?;
        let mut entries = BTreeMap::new();
        for declaration in owned.declarations.values() {
            let CallableImplementation::Native(binding) = &declaration.function.implementation
            else {
                return Err(RuntimeError::metadata_conflict(
                    "native method has no Rust binding",
                ));
            };
            entries
                .entry(binding.clone())
                .or_insert_with(Vec::new)
                .push(declaration.clone());
        }
        let storage_types: Vec<_> = owned
            .types
            .iter()
            .filter(|(_, ty)| matches!(ty.kind, TypeDefKind::NativeStorage(_)))
            .collect();
        if storage_types.len() != storage.len()
            || storage_types.iter().any(|(id, ty)| {
                !ty.fields.is_empty()
                    || storage.get(id).is_none_or(|storage| {
                        ty.kind != TypeDefKind::NativeStorage(storage.layout())
                    })
            })
        {
            return Err(RuntimeError::metadata_conflict(
                "native storage entries differ from their declared types",
            ));
        }
        let mut available = owned.clone();
        available.merge(providers)?;
        available.validate_paths()?;
        available.validate_module_declarations(&declaration)?;
        // Owned traits and implementation bounds are common to every binding.
        // A binding extends this closed seed only with its own signature/proofs.
        let mut required_source_traits = explicit_owner_pins.clone();

        let base = available.dependency_closure(
            owned.traits.keys().cloned(),
            iter::empty(),
            [&declaration],
        )?;
        let dependencies = available.module_dependencies(
            &base,
            &declaration,
            &mut required_source_traits,
            entries.values().flatten(),
        )?;
        let mut checked = owned.clone();
        checked.merge(&dependencies)?;
        checked.copy_rust_types(&available)?;
        checked.check_implementations([&declaration])?;
        checked.validate_callable_contracts()?;
        let mut registrations = Vec::new();
        let mut registry = NativeRegistry::default();
        for (id, binding) in bindings {
            let declarations = entries.remove(&id).ok_or_else(|| {
                RuntimeError::metadata_conflict("unknown or duplicate native binding")
            })?;
            let required_catalog = checked.binding_dependencies(&base, &declarations)?;
            let registration = Arc::new(BindingRegistration::new(
                declarations,
                binding,
                required_catalog,
            ));
            registry.install(registration.clone())?;
            registrations.push(registration);
        }
        if !entries.is_empty() {
            return Err(RuntimeError::metadata_conflict(
                "missing native implementation binding",
            ));
        }
        let mut dependencies = dependencies;
        for target in declaration.exports.values() {
            let owner = available.checked_export_owner(target)?;
            if let Some(contract) = available.traits.get(target) {
                dependencies.insert(target.clone(), contract.clone())?;
            } else {
                dependencies.insert_type(
                    owner.clone(),
                    available.types.get(&owner).expect("checked export").clone(),
                )?;
            }
        }
        let required = dependencies.foreign_to(&owned)?;
        let mut declaration = declaration;
        declaration.dependencies.extend(
            required
                .traits
                .keys()
                .cloned()
                .chain(required.types.keys().cloned())
                .chain(required.declarations.keys().cloned())
                .chain(required.implementations.keys().cloned())
                .chain(required.source_impls.keys().cloned())
                .map(|id| id.module().clone())
                .filter(|owner| *owner != declaration.identity),
        );
        available.validate_module_shape(&declaration)?;
        let authored_required = required.nonempty_authored_contracts();
        let installed_required = if let Some(authored) = &authored_required {
            required.foreign_to(authored)?
        } else {
            required
        };
        Ok(Self {
            declaration: Arc::new(declaration),
            bindings: registrations.into(),
            owned,
            catalog: checked,
            installed_required,
            authored_required,
            required_source_traits: Arc::new(required_source_traits),
            explicit_owner_pins: Arc::new(explicit_owner_pins),
            authored_seed: providers.nonempty_authored_contracts(),
            storage: Arc::new(storage),
            path_bindings: Arc::new(indexed_paths),
        })
    }

    pub fn declaration(&self) -> &ModuleDecl {
        &self.declaration
    }

    /// Extract editable declaration records.
    /// This does not transfer installation or binding verification evidence.
    pub fn to_declaration(&self) -> ModuleDecl {
        self.declaration.as_ref().clone()
    }

    /// Canonical trait names that this importer's executable must carry, even without calls.
    /// Pass identities, not the installation's expected ABIs, to compiler contract emission.
    pub fn required_source_traits(&self) -> &BTreeSet<DefinitionId> {
        &self.required_source_traits
    }

    /// Return the independently verified owner ABI for a mandatory imported trait.
    ///
    /// Names outside
    /// `required_source_traits()` are rejected, even if present in the authoring catalog.
    pub fn required_source_trait_contract(&self, path: &DefinitionId) -> NativeResult<TraitDef> {
        if !self.required_source_traits.contains(path) {
            return Err(RuntimeError::metadata_conflict(format!(
                "not a mandatory source trait for {}: {path:?}",
                self.declaration().identity
            )));
        }
        let required = self.authored_required.as_ref().ok_or_else(|| {
            RuntimeError::metadata_conflict("missing verified source trait requirements")
        })?;
        let (_, abi) = retained_source_trait(required, path)?;
        Ok(abi.clone())
    }

    pub fn catalog(&self) -> DeclarationCatalog {
        self.catalog.clone()
    }

    pub fn install(&self, runtime: &mut Runtime) -> NativeResult<()> {
        Self::install_all(slice::from_ref(self), runtime)
    }

    /// Publish a mutually dependent foundation as one validated installation.
    pub fn install_all(modules: &[Self], runtime: &mut Runtime) -> NativeResult<()> {
        runtime.check_initial_publication()?;
        let mut staged = runtime.native_entries.clone();
        staged.metadata = runtime.types.snapshot();
        Self::install_batch(modules, &mut staged)?;
        let host_types = runtime.host.prepare_native_registration(&staged)?;
        // No callbacks run during preparation. Publishing these owned values
        // together cannot leave entries installed without their reflected schema.
        runtime.types = staged.metadata.runtime_registry();
        runtime.native_entries = staged;
        host_types.publish(&mut runtime.host);
        Ok(())
    }

    pub(crate) fn install_batch(
        modules: &[Self],
        registry: &mut NativeRegistry,
    ) -> NativeResult<()> {
        let mut staged = registry.clone();
        for module in modules {
            module.publish_owners(&mut staged)?;
        }
        let contracts = staged.validation_contracts()?;
        for module in modules {
            module.publish_bindings(&mut staged, &contracts)?;
        }
        contracts.validate_callable_contracts()?;
        contracts.validate_paths()?;
        staged.metadata = staged.metadata.prepare(&contracts)?;
        *registry = staged;
        Ok(())
    }

    fn publish_owners(&self, registry: &mut NativeRegistry) -> NativeResult<()> {
        if &self.declaration().identity == future_declaration().module() {
            return Err(RuntimeError::metadata_conflict(
                "core Future belongs to authored core source",
            ));
        }
        let owned = &self.owned;
        for id in owned.traits.keys() {
            if registry.catalog.traits.get(id).is_some() {
                return Err(RuntimeError::metadata_conflict(
                    "duplicate native trait owner",
                ));
            }
        }
        for id in owned.types.keys() {
            if registry.catalog.types.get(id).is_some() {
                return Err(RuntimeError::metadata_conflict(
                    "duplicate native type owner",
                ));
            }
        }
        for (id, storage) in self.storage.iter() {
            if registry
                .storage
                .insert(id.clone(), storage.clone())
                .is_some()
            {
                return Err(RuntimeError::metadata_conflict(
                    "duplicate native storage owner",
                ));
            }
        }
        registry.catalog.merge(owned)?;
        let mut expected = BTreeSet::new();
        if let Some(required) = &self.authored_required {
            for path in self.required_source_traits() {
                let (id, abi) = retained_source_trait(required, path)?;
                if self.explicit_owner_pins.contains(path) {
                    registry.pin_source_trait(id.clone(), abi)?;
                }
                expected.insert(id);
            }
            registry
                .record_authored_requirements(&self.declaration().identity, required.clone())?;
        }
        registry.owned_traits.extend(owned.traits.keys().cloned());
        registry.install_scripts(self.declaration())?;
        let owner = DefinitionId::root(self.declaration().identity.clone())
            .map_err(|error| RuntimeError::metadata_conflict(error.to_string()))?;
        if let Some(installed) = registry.required_source_traits.get(&owner) {
            if installed != &expected {
                return Err(RuntimeError::metadata_conflict(
                    "conflicting source trait reference owner",
                ));
            }
        } else {
            registry.required_source_traits.insert(owner, expected);
        }
        for (root, adapters) in self.path_bindings.iter() {
            if registry
                .path_bindings
                .insert(root.clone(), adapters.clone())
                .is_some()
            {
                return Err(RuntimeError::metadata_conflict(
                    "duplicate manual path owner",
                ));
            }
        }
        Ok(())
    }

    fn publish_bindings(
        &self,
        registry: &mut NativeRegistry,
        contracts: &DeclarationCatalog,
    ) -> NativeResult<()> {
        if !self.installed_required.satisfied_by(&registry.catalog)? {
            return Err(RuntimeError::metadata_conflict(
                "native module dependency is not installed",
            ));
        }
        contracts.check_implementations([self.declaration()])?;
        for registration in self.bindings.iter() {
            registry.install(registration.clone())?;
        }
        Ok(())
    }

    pub fn trait_id(&self, name: &str) -> NativeResult<DefinitionId> {
        if !self
            .declaration()
            .traits
            .iter()
            .any(|contract| contract.name == name)
        {
            return Err(RuntimeError::metadata_conflict("unknown native trait"));
        }
        self.declaration()
            .definition(DefinitionKind::Trait, name)
            .map_err(|error| RuntimeError::metadata_conflict(error.to_string()))
    }
}

fn retained_source_trait<'a>(
    required: &'a DeclarationCatalog,
    path: &DefinitionId,
) -> NativeResult<(DefinitionId, &'a TraitDef)> {
    required
        .traits
        .get(path)
        .map(|abi| (path.clone(), abi))
        .ok_or_else(|| {
            RuntimeError::metadata_conflict(format!(
                "missing verified source trait contract: {path:?}"
            ))
        })
}
