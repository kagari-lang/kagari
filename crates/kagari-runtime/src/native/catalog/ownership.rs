//! Native catalog ownership and exact contract selection.
use crate::{
    error::RuntimeError,
    native::{
        catalog::DeclarationCatalog,
        module::NativeModule,
        types::{CheckedTraitRef, CheckedTypeRef, TraitRef, TypeRef},
    },
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_contract::declarations::{
    NativeDeclaration, TraitDef, TypeDef,
    module::{ImplDecl, ModuleDecl},
    ownership::ReceiverOwners,
    package::ModuleTypeCatalog,
};
use std::{collections::BTreeMap, sync::Arc};

const NOMINAL_KINDS: [DefinitionKind; 4] = [
    DefinitionKind::Struct,
    DefinitionKind::Enum,
    DefinitionKind::NativeType,
    DefinitionKind::HostType,
];

fn conflict(cause: impl ToString) -> RuntimeError {
    RuntimeError::metadata_conflict(cause.to_string())
}

impl DeclarationCatalog {
    /// Whether an actual module provider was collected, rather than merely referenced.
    pub(crate) fn contains_module(&self, identity: &ModuleIdentity) -> bool {
        self.module_owners.contains(identity)
    }

    /// Validate declaration providers in one catalog.
    pub fn from_declarations<'a>(
        modules: impl IntoIterator<Item = &'a ModuleDecl>,
    ) -> Result<Self, RuntimeError> {
        let modules = modules.into_iter().collect::<Vec<_>>();
        let catalog = Self::declared(modules.iter().copied())?;
        for module in &modules {
            catalog.validate_module_declarations(module)?;
        }
        catalog.check_implementations(modules.iter().copied())?;
        catalog.validate_callable_contracts()?;
        catalog.validate_paths()?;
        Ok(catalog)
    }

    pub(crate) fn receiver_owners(
        &self,
        extra: Option<&ModuleDecl>,
    ) -> Result<ReceiverOwners, RuntimeError> {
        let types = self.types.iter().map(|(id, ty)| (id.module(), ty));
        ReceiverOwners::from_types(
            types.chain(
                extra
                    .into_iter()
                    .flat_map(|module| module.types.iter().map(|ty| (&module.identity, ty))),
            ),
        )
        .map_err(conflict)
    }

    /// Select a real module's complete type contracts for independent declaration export.
    /// Source headers are not executable contracts; query those through `type_header`
    /// and `trait_header`. This does not publish a module or grant visibility to names.
    pub fn module_types(&self, owner: &ModuleIdentity) -> Result<ModuleTypeCatalog, RuntimeError> {
        if !self.contains_module(owner) {
            return Err(conflict(format!("no selected module owner {owner}")));
        }
        if self.checked.as_ref().is_some_and(|checked| {
            checked
                .types
                .keys()
                .chain(checked.traits.keys())
                .any(|id| id.module() == owner)
        }) {
            return Err(conflict(
                "checked source headers are not complete type contracts",
            ));
        }
        ModuleTypeCatalog::select(
            owner,
            &self.types,
            &self.traits,
            &CancellationToken::default(),
        )
        .map_err(conflict)
    }

    /// Resolve a complete trait contract by its portable declaration identity.
    pub fn trait_reference(&self, declaration: &DefinitionId) -> Result<TraitRef, RuntimeError> {
        let contract = self
            .traits
            .get(declaration)
            .ok_or_else(|| conflict("unknown native trait declaration"))?;
        Ok(TraitRef {
            id: declaration.clone(),
            contract: Arc::new(contract.clone()),
        })
    }

    /// Resolve a nominal by its owner's name. Consult declared records, not merely
    /// references (which can be stale or unprovided).
    pub fn named_type(&self, owner: &ModuleIdentity, name: &str) -> Result<TypeRef, RuntimeError> {
        let id = named_nominal(owner, name, |id| self.types.contains_key(id))?;
        self.type_reference(&id)
    }

    /// Resolve a canonical name only if this catalog selected its nominal contract.
    pub fn type_reference(&self, declaration: &DefinitionId) -> Result<TypeRef, RuntimeError> {
        let contract = self
            .types
            .get(declaration)
            .ok_or_else(|| conflict("unknown native type declaration"))?;
        Ok(TypeRef::from_record(declaration.clone(), contract))
    }

    /// Resolve a type for pre-seal authoring, without requiring installation policy.
    pub fn checked_type_reference(
        &self,
        id: &DefinitionId,
    ) -> Result<CheckedTypeRef, RuntimeError> {
        Ok(CheckedTypeRef::new(id.clone(), self.type_header(id)?))
    }

    /// Resolve a nominal for pre-seal authoring, excluding mere references.
    pub fn checked_named_type(
        &self,
        owner: &ModuleIdentity,
        name: &str,
    ) -> Result<CheckedTypeRef, RuntimeError> {
        let id = named_nominal(owner, name, |id| {
            self.types.contains_key(id)
                || self
                    .checked
                    .as_ref()
                    .is_some_and(|checked| checked.types.contains_key(id))
        })?;
        self.checked_type_reference(&id)
    }

    /// Resolve a trait for pre-seal authoring, without selecting a default binding.
    pub fn checked_trait_reference(
        &self,
        id: &DefinitionId,
    ) -> Result<CheckedTraitRef, RuntimeError> {
        Ok(CheckedTraitRef::new(id.clone(), self.trait_header(id)?))
    }

    /// Reconstruct a native authoring view, including the original verified public seeds.
    /// Unused seed records are not installation or executable admission requirements.
    pub fn from_modules(modules: &[&NativeModule]) -> Result<Self, RuntimeError> {
        let mut result = Self::default();
        for module in modules {
            if let Some(seed) = &module.authored_seed {
                result.merge(seed)?;
            }
            result.merge(&module.catalog())?;
        }
        Ok(result)
    }

    pub(crate) fn declared<'a>(
        modules: impl IntoIterator<Item = &'a ModuleDecl>,
    ) -> Result<Self, RuntimeError> {
        let mut result = Self::default();
        for module in modules {
            module
                .declared_definitions(&CancellationToken::default())
                .map_err(conflict)?;
            let root = DefinitionId::root(module.identity.clone()).map_err(conflict)?;
            if !Arc::make_mut(&mut result.module_owners).insert(module.identity.clone()) {
                return Err(conflict(format!(
                    "duplicate module owner: {}",
                    module.identity
                )));
            }
            Arc::make_mut(&mut result.documentation).extend(module.documentation.clone());
            for ty in &module.types {
                let id = root
                    .child(ty.kind.definition_kind(), &ty.name, 0)
                    .map_err(conflict)?;
                let contract = ty.clone();
                insert_contract(
                    &mut result.types,
                    id,
                    contract,
                    "conflicting native storage type contracts",
                )?;
            }
            for contract in &module.traits {
                let id = root
                    .child(DefinitionKind::Trait, &contract.name, 0)
                    .map_err(conflict)?;
                let contract = contract.clone();
                insert_contract(
                    &mut result.traits,
                    id,
                    contract,
                    "conflicting native trait contracts",
                )?;
            }
            for declaration in module.native_declarations().map_err(conflict)? {
                result.insert_declaration(declaration)?;
            }
            for (index, implementation) in module.implementations.iter().enumerate() {
                let occurrence = u32::try_from(index)
                    .map_err(|_| conflict("native implementation identity exhausted"))?;
                let id = root
                    .child(DefinitionKind::Impl, "", occurrence)
                    .map_err(conflict)?;
                result.insert_implementation(id, implementation)?;
            }
            let mut paths = BTreeMap::<_, Vec<_>>::new();
            for path in &module.paths {
                paths
                    .entry(path.root.clone())
                    .or_default()
                    .push(path.clone());
            }
            for (root, paths) in paths {
                insert_contract(
                    &mut result.paths,
                    root,
                    paths,
                    "conflicting native root path contracts",
                )?;
            }
        }
        Ok(result)
    }

    pub(crate) fn insert(
        &mut self,
        id: DefinitionId,
        contract: TraitDef,
    ) -> Result<(), RuntimeError> {
        if self.is_authored_definition(&id) && self.traits.get(&id).is_none() {
            return Err(conflict("cannot extend verified public trait declarations"));
        }
        insert_contract(
            &mut self.traits,
            id,
            contract,
            "conflicting native trait contracts",
        )
    }

    pub(crate) fn insert_type(
        &mut self,
        id: DefinitionId,
        contract: TypeDef,
    ) -> Result<(), RuntimeError> {
        if self.is_authored_definition(&id) && self.types.get(&id).is_none() {
            return Err(conflict("cannot extend verified public type declarations"));
        }
        insert_contract(
            &mut self.types,
            id,
            contract,
            "conflicting native storage type contracts",
        )
    }

    pub(crate) fn insert_declaration(
        &mut self,
        declaration: NativeDeclaration,
    ) -> Result<(), RuntimeError> {
        insert_contract(
            &mut self.declarations,
            declaration.declaration.clone(),
            declaration,
            "conflicting native template declarations",
        )
    }

    pub(in crate::native) fn insert_implementation(
        &mut self,
        id: DefinitionId,
        implementation: &ImplDecl,
    ) -> Result<(), RuntimeError> {
        if self.implementations.get(&id).is_none() && self.implementations.len() >= 4096 {
            return Err(conflict(
                "native implementation catalog exceeds proof limits",
            ));
        }
        let implementation = implementation.clone();
        insert_contract(
            &mut self.implementations,
            id,
            implementation,
            "conflicting native implementation contracts",
        )
    }

    pub(crate) fn merge(&mut self, other: &Self) -> Result<(), RuntimeError> {
        if other.checked.is_some() {
            return Err(conflict(
                "checked source headers are not executable dependencies",
            ));
        }
        self.check_authored_origins(other)?;
        other.check_authored_origins(self)?;
        self.check_type_namespace(other)?;
        if union_len(&self.implementations, &other.implementations)
            + union_len(&self.source_impls, &other.source_impls)
            > 4096
        {
            return Err(conflict(
                "native implementation catalog exceeds proof limits",
            ));
        }
        merge_records(
            &mut self.types,
            &other.types,
            "conflicting native storage type contracts",
        )?;
        merge_records(
            &mut self.traits,
            &other.traits,
            "conflicting native trait contracts",
        )?;
        merge_records(
            &mut self.declarations,
            &other.declarations,
            "conflicting native template declarations",
        )?;
        merge_records(
            &mut self.implementations,
            &other.implementations,
            "conflicting native implementation contracts",
        )?;
        merge_records(
            &mut self.source_impls,
            &other.source_impls,
            "conflicting authored implementation contracts",
        )?;
        merge_records(
            &mut self.paths,
            &other.paths,
            "conflicting native root path contracts",
        )?;
        if !other.documentation.is_empty() {
            Arc::make_mut(&mut self.documentation).extend(
                other
                    .documentation
                    .iter()
                    .map(|(id, text)| (id.clone(), text.clone())),
            );
        }
        self.merge_rust_types(other)?;
        Arc::make_mut(&mut self.module_owners).extend(other.module_owners.iter().cloned());
        if !other.authored.is_empty() {
            Arc::make_mut(&mut self.authored)
                .extend(other.authored.iter().map(|(k, v)| (k.clone(), *v)));
        }
        merge_records(
            &mut self.authored_types,
            &other.authored_types,
            "conflicting built-in source type origin",
        )?;
        Ok(())
    }

    // Exact contracts may be shared by providers, but different kinds cannot
    // claim the same type name. References alone do not occupy names.
    fn check_type_namespace(&self, other: &Self) -> Result<(), RuntimeError> {
        for id in other.types.keys().chain(other.traits.keys()) {
            if self.checked.as_ref().is_some_and(|checked| {
                checked.types.contains_key(id) || checked.traits.contains_key(id)
            }) {
                return Err(conflict(
                    "complete contract overlaps a checked source declaration",
                ));
            }
            let owner = id.module();
            let root = id.parent().expect("type namespace entry has an owner");
            let name = id.name().expect("type namespace entry has a name");
            let collision = NOMINAL_KINDS
                .into_iter()
                .chain([DefinitionKind::Trait])
                .filter(|kind| Some(*kind) != id.kind())
                .filter_map(|kind| root.child(kind, name, 0).ok())
                .any(|id| {
                    self.types.contains_key(&id)
                        || self.traits.contains_key(&id)
                        || self.checked.as_ref().is_some_and(|checked| {
                            checked.types.contains_key(&id) || checked.traits.contains_key(&id)
                        })
                });
            if collision {
                return Err(conflict(format!(
                    "conflicting type namespace declarations for {owner}::{}",
                    name
                )));
            }
        }
        Ok(())
    }

    /// Check the exact contracts in this view against candidate providers.
    /// Authored requirements need a verified owner, never an ABI-identical native declaration.
    /// Compatible ABI may come from a different compiled product. This metadata check neither
    /// validates a program for execution nor installs bindings or grants access to host state.
    pub fn satisfied_by(&self, installed: &Self) -> Result<bool, RuntimeError> {
        Ok(self.checked.is_none()
            && installed.checked.is_none()
            && self.origins_satisfied_by(installed)?
            && subset(&self.types, &installed.types)
            && subset(&self.traits, &installed.traits)
            && subset(&self.declarations, &installed.declarations)
            && subset(&self.implementations, &installed.implementations)
            && subset(&self.source_impls, &installed.source_impls)
            && subset(&self.paths, &installed.paths))
    }

    pub(crate) fn check_implementations<'a>(
        &self,
        modules: impl IntoIterator<Item = &'a ModuleDecl>,
    ) -> Result<(), RuntimeError> {
        let traits = self
            .traits
            .iter()
            .map(|(id, contract)| (id.clone(), contract))
            .collect();
        for module in modules {
            module
                .validate_trait_implementations(&traits)
                .map_err(conflict)?;
        }
        Ok(())
    }
}

fn named_nominal(
    owner: &ModuleIdentity,
    name: &str,
    contains: impl FnMut(&DefinitionId) -> bool,
) -> Result<DefinitionId, RuntimeError> {
    let root = DefinitionId::root(owner.clone()).map_err(conflict)?;
    let mut matches = NOMINAL_KINDS
        .into_iter()
        .filter_map(|kind| root.child(kind, name, 0).ok())
        .filter(contains);
    let id = matches
        .next()
        .ok_or_else(|| conflict(format!("unknown type {owner}::{name}")))?;
    if matches.next().is_some() {
        return Err(conflict(format!("ambiguous type {owner}::{name}")));
    }
    Ok(id)
}

pub(super) fn insert_contract<T: Clone + PartialEq>(
    map: &mut Arc<BTreeMap<DefinitionId, T>>,
    id: DefinitionId,
    contract: T,
    message: &str,
) -> Result<(), RuntimeError> {
    if let Some(previous) = map.get(&id) {
        if previous != &contract {
            return Err(conflict(message));
        }
    } else {
        Arc::make_mut(map).insert(id, contract);
    }
    Ok(())
}

fn merge_records<T: Clone + PartialEq>(
    target: &mut Arc<BTreeMap<DefinitionId, T>>,
    source: &Arc<BTreeMap<DefinitionId, T>>,
    message: &str,
) -> Result<(), RuntimeError> {
    if source.is_empty() || Arc::ptr_eq(target, source) {
        return Ok(());
    }
    if target.is_empty() {
        *target = source.clone();
        return Ok(());
    }
    if source
        .iter()
        .any(|(id, record)| target.get(id).is_some_and(|existing| existing != record))
    {
        return Err(conflict(message));
    }
    if !subset(source, target) {
        Arc::make_mut(target).extend(
            source
                .iter()
                .map(|(id, record)| (id.clone(), record.clone())),
        );
    }
    Ok(())
}

fn subset<T: PartialEq>(
    source: &BTreeMap<DefinitionId, T>,
    target: &BTreeMap<DefinitionId, T>,
) -> bool {
    source
        .iter()
        .all(|(id, record)| target.get(id) == Some(record))
}

fn union_len<T>(a: &BTreeMap<DefinitionId, T>, b: &BTreeMap<DefinitionId, T>) -> usize {
    a.len() + b.keys().filter(|id| !a.contains_key(*id)).count()
}
