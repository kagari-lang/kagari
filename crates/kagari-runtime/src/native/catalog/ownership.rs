//! Native catalog values and keys share an explicit checked identity context.
use crate::{
    error::RuntimeError,
    native::{
        catalog::DeclarationCatalog,
        module::NativeModule,
        types::{TraitRef, TypeRef},
    },
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity,
        definition::DefinitionId as DeclarationName,
        map::{DefinitionContext, DefinitionMap},
        metadata::DefinitionMetadata,
        scoped::{DefinitionReferences, RemapDefinitions},
        table::{DefinitionId, DefinitionTable},
    },
};
use kagari_contract::types::identity;
use kagari_types::declaration::{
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

    /// Validate scoped declaration providers after explicit adoption into one catalog.
    pub fn from_declarations<'a>(
        modules: impl IntoIterator<Item = &'a DefinitionMetadata<ModuleDecl>>,
    ) -> Result<Self, RuntimeError> {
        let context = DefinitionContext::new().map_err(conflict)?;
        let modules = modules
            .into_iter()
            .map(|module| {
                module
                    .import_into(&context, &CancellationToken::default())
                    .map(|metadata| metadata.into_records())
                    .map_err(conflict)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let catalog = Self::declared(&modules, &context)?;
        for module in &modules {
            catalog.validate_module_declarations(module)?;
        }
        catalog.check_implementations(&modules)?;
        catalog.validate_callable_contracts()?;
        catalog.validate_paths()?;
        Ok(catalog)
    }

    pub(crate) fn receiver_owners(
        &self,
        extra: Option<&ModuleDecl>,
    ) -> Result<ReceiverOwners, RuntimeError> {
        let definitions = self.definitions();
        let types = self
            .types
            .entries()
            .map(|(id, ty)| definitions.resolve(id).map(|view| (view.module(), ty)))
            .collect::<Result<Vec<_>, _>>()
            .map_err(conflict)?;
        ReceiverOwners::from_types(
            types.into_iter().chain(
                extra
                    .into_iter()
                    .flat_map(|module| module.types.iter().map(|ty| (&module.identity, ty))),
            ),
        )
        .map_err(conflict)
    }

    /// Select a real module's type contracts for independent declaration export.
    /// This does not publish that module or grant visibility to its names.
    pub fn module_types(&self, owner: &ModuleIdentity) -> Result<ModuleTypeCatalog, RuntimeError> {
        if !self.contains_module(owner) {
            return Err(conflict(format!("no selected module owner {owner}")));
        }
        ModuleTypeCatalog::select(
            owner,
            &self.types,
            &self.traits,
            &CancellationToken::default(),
        )
        .map_err(conflict)
    }

    /// Resolve a checked trait by its portable declaration identity.
    pub fn trait_reference(&self, declaration: &DeclarationName) -> Result<TraitRef, RuntimeError> {
        let definitions = self.definitions();
        let (id, contract) = definitions
            .lookup(declaration)
            .and_then(|id| self.traits.get_id(id).map(|contract| (id, contract)))
            .ok_or_else(|| conflict("unknown native trait declaration"))?;
        Ok(TraitRef {
            id,
            definitions,
            contract: Arc::new(contract.clone()),
        })
    }

    /// Resolve a nominal by its owner's name. Consult declared records, not merely
    /// interned identities (the latter can include stale or unprovided references).
    pub fn named_type(&self, owner: &ModuleIdentity, name: &str) -> Result<TypeRef, RuntimeError> {
        let definitions = self.definitions();
        let root = definitions
            .lookup_root(owner)
            .ok_or_else(|| conflict(format!("unknown type {owner}::{name}")))?;
        let mut matches = NOMINAL_KINDS
            .into_iter()
            .filter_map(|kind| definitions.lookup_child(root, kind, name, 0))
            .filter(|id| self.types.get_id(*id).is_some());
        let id = matches
            .next()
            .ok_or_else(|| conflict(format!("unknown type {owner}::{name}")))?;
        if matches.next().is_some() {
            return Err(conflict(format!("ambiguous type {owner}::{name}")));
        }
        Ok(TypeRef::from_record(
            id,
            definitions,
            self.types.get_id(id).expect("selected type"),
        ))
    }

    /// Resolve a canonical name only if this catalog selected its nominal contract.
    pub fn type_reference(&self, declaration: &DeclarationName) -> Result<TypeRef, RuntimeError> {
        let definitions = self.definitions();
        let (id, contract) = definitions
            .lookup(declaration)
            .and_then(|id| self.types.get_id(id).map(|contract| (id, contract)))
            .ok_or_else(|| conflict("unknown native type declaration"))?;
        Ok(TypeRef::from_record(id, definitions, contract))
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

    pub(crate) fn definitions(&self) -> DefinitionTable {
        self.types.context().snapshot()
    }

    pub(crate) fn declared<'a>(
        modules: impl IntoIterator<Item = &'a ModuleDecl>,
        context: &DefinitionContext,
    ) -> Result<Self, RuntimeError> {
        let mut result = Self::in_context(context.clone());
        for module in modules {
            let definitions = module.collect_definitions(context).map_err(conflict)?;
            let root = definitions
                .lookup_root(&module.identity)
                .expect("collected module identity");
            if !Arc::make_mut(&mut result.module_owners).insert(module.identity.clone()) {
                return Err(conflict(format!(
                    "duplicate module owner: {}",
                    module.identity
                )));
            }
            Arc::make_mut(&mut result.documentation).extend(module.documentation.clone());
            for ty in &module.types {
                let id = context
                    .intern_child(root, ty.kind.definition_kind(), &ty.name, 0)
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
                let id = context
                    .intern_child(root, DefinitionKind::Trait, &contract.name, 0)
                    .map_err(conflict)?;
                let contract = contract.clone();
                insert_contract(
                    &mut result.traits,
                    id,
                    contract,
                    "conflicting native trait contracts",
                )?;
            }
            for declaration in module.native_declarations(&definitions).map_err(conflict)? {
                result.insert_declaration(declaration)?;
            }
            for (index, implementation) in module.implementations.iter().enumerate() {
                let occurrence = u32::try_from(index)
                    .map_err(|_| conflict("native implementation identity exhausted"))?;
                let id = context
                    .intern_child(root, DefinitionKind::Impl, "", occurrence)
                    .map_err(conflict)?;
                result.insert_implementation(id, implementation)?;
            }
            let mut paths = BTreeMap::<_, Vec<_>>::new();
            for path in &module.paths {
                paths.entry(path.root).or_default().push(path.clone());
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
        result.collect_implicit_definitions()?;
        Ok(result)
    }

    pub(crate) fn insert(
        &mut self,
        id: DefinitionId,
        contract: TraitDef,
    ) -> Result<(), RuntimeError> {
        if self.is_authored_definition(id)? && self.traits.get_id(id).is_none() {
            return Err(conflict("cannot extend verified public trait declarations"));
        }
        check_scope(&contract, &self.definitions())?;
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
        if self.is_authored_definition(id)? && self.types.get_id(id).is_none() {
            return Err(conflict("cannot extend verified public type declarations"));
        }
        check_scope(&contract, &self.definitions())?;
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
        check_scope(&declaration, &self.definitions())?;
        insert_contract(
            &mut self.declarations,
            declaration.declaration,
            declaration,
            "conflicting native template declarations",
        )
    }

    pub(super) fn insert_implementation(
        &mut self,
        id: DefinitionId,
        implementation: &ImplDecl,
    ) -> Result<(), RuntimeError> {
        check_scope(implementation, &self.definitions())?;
        if self.implementations.get_id(id).is_none() && self.implementations.len() >= 4096 {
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
        self.check_authored_origins(other)?;
        other.check_authored_origins(self)?;
        self.check_type_namespace(other)?;
        if self
            .implementations
            .union_len(&other.implementations)
            .map_err(conflict)?
            + self
                .source_impls
                .union_len(&other.source_impls)
                .map_err(conflict)?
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
        let documentation = self.import_documentation(other)?;
        Arc::make_mut(&mut self.documentation)
            .extend(documentation.iter().map(|(id, text)| (*id, text.clone())));
        self.merge_rust_types(other)?;
        self.collect_implicit_definitions()?;
        Arc::make_mut(&mut self.module_owners).extend(other.module_owners.iter().cloned());
        if !other.authored.is_empty() {
            Arc::make_mut(&mut self.authored)
                .extend(other.authored.iter().map(|(k, v)| (k.clone(), *v)));
        }
        Ok(())
    }

    // Exact contracts may be shared by providers, but different kinds cannot
    // claim the same type name. Interned references alone do not occupy names.
    fn check_type_namespace(&self, other: &Self) -> Result<(), RuntimeError> {
        if (self.types.is_empty() && self.traits.is_empty())
            || (other.types.is_empty() && other.traits.is_empty())
        {
            return Ok(());
        }
        let existing = self.definitions();
        let incoming = other.definitions();
        for id in other.types.ids().chain(other.traits.ids()) {
            let view = incoming.resolve(id).map_err(conflict)?;
            let owner = view.module();
            let Some(root) = existing.lookup_root(owner) else {
                continue;
            };
            let segment = view.last().expect("type namespace entry has a name");
            let collision = NOMINAL_KINDS
                .into_iter()
                .chain([DefinitionKind::Trait])
                .filter(|kind| *kind != segment.kind)
                .filter_map(|kind| existing.lookup_child(root, kind, segment.name, 0))
                .any(|id| self.types.get_id(id).is_some() || self.traits.get_id(id).is_some());
            if collision {
                return Err(conflict(format!(
                    "conflicting type namespace declarations for {owner}::{}",
                    segment.name
                )));
            }
        }
        Ok(())
    }

    pub(super) fn import_documentation(
        &self,
        other: &Self,
    ) -> Result<Arc<BTreeMap<DefinitionId, String>>, RuntimeError> {
        if self.definitions().id() == other.definitions().id() {
            return Ok(other.documentation.clone());
        }
        let remap = self
            .types
            .context()
            .import(&other.definitions(), other.documentation.keys().copied())
            .map_err(conflict)?;
        let entries = other
            .documentation
            .iter()
            .map(|(id, text)| Ok((remap.map(*id).map_err(conflict)?, text.clone())))
            .collect::<Result<_, RuntimeError>>()?;
        Ok(Arc::new(entries))
    }

    /// Importing explicit references does not collect implicit member names.
    /// Register those names separately; this operation grants no ABI authority.
    pub(super) fn collect_implicit_definitions(&self) -> Result<(), RuntimeError> {
        let context = self.types.context();
        identity::collect_language(context, &CancellationToken::default()).map_err(conflict)?;
        for (owner, ty) in self.types.entries() {
            for field in &ty.fields {
                context
                    .intern_child(owner, DefinitionKind::Field, &field.name, 0)
                    .map_err(conflict)?;
            }
            for variant in &ty.variants {
                context
                    .intern_child(owner, DefinitionKind::Variant, &variant.name, 0)
                    .map_err(conflict)?;
            }
        }
        for (owner, contract) in self.traits.entries() {
            for method in &contract.methods {
                context
                    .intern_child(owner, DefinitionKind::Method, &method.name, 0)
                    .map_err(conflict)?;
            }
        }
        let implementation_methods = self
            .implementations
            .entries()
            .map(|(id, imp)| (id, &imp.methods))
            .chain(
                self.source_impls
                    .entries()
                    .map(|(id, table)| (id, &table.methods)),
            );
        for (owner, methods) in implementation_methods {
            for method in methods {
                context
                    .intern_child(owner, DefinitionKind::Method, &method.name, 0)
                    .map_err(conflict)?;
            }
        }
        Ok(())
    }

    /// Check the exact scoped contracts in this view against candidate providers.
    /// Authored requirements need a verified owner, never an ABI-identical native declaration.
    /// Compatible ABI may come from a different compiled product. This metadata check neither
    /// validates a program for execution nor installs bindings or grants access to host state.
    pub fn satisfied_by(&self, installed: &Self) -> Result<bool, RuntimeError> {
        Ok(self.origins_satisfied_by(installed)?
            && subset(&self.types, &installed.types)?
            && subset(&self.traits, &installed.traits)?
            && subset(&self.declarations, &installed.declarations)?
            && subset(&self.implementations, &installed.implementations)?
            && subset(&self.source_impls, &installed.source_impls)?
            && subset(&self.paths, &installed.paths)?)
    }

    pub(crate) fn check_implementations<'a>(
        &self,
        modules: impl IntoIterator<Item = &'a ModuleDecl>,
    ) -> Result<(), RuntimeError> {
        let traits = self.traits.entries().collect();
        let definitions = self.definitions();
        for module in modules {
            module
                .validate_trait_implementations(&traits, &definitions)
                .map_err(conflict)?;
        }
        Ok(())
    }
}

fn check_scope(
    records: &impl DefinitionReferences,
    definitions: &DefinitionTable,
) -> Result<(), RuntimeError> {
    records
        .visit_definition_ids(
            &mut |id| Ok(definitions.resolve(*id).map(|_| ())?),
            &CancellationToken::default(),
        )
        .map_err(conflict)
}

pub(super) fn insert_contract<T: Clone + PartialEq>(
    map: &mut Arc<DefinitionMap<T>>,
    id: DefinitionId,
    contract: T,
    message: &str,
) -> Result<(), RuntimeError> {
    if let Some(previous) = map.get_id(id) {
        if previous != &contract {
            return Err(conflict(message));
        }
    } else {
        Arc::make_mut(map)
            .insert_id(id, contract)
            .map_err(conflict)?;
    }
    Ok(())
}

fn merge_records<T: RemapDefinitions + Clone + PartialEq>(
    target: &mut Arc<DefinitionMap<T>>,
    source: &Arc<DefinitionMap<T>>,
    message: &str,
) -> Result<(), RuntimeError> {
    if source.is_empty() || Arc::ptr_eq(target, source) {
        return Ok(());
    }
    let source = if source.context().snapshot().id() == target.context().snapshot().id() {
        source.clone()
    } else {
        Arc::new(
            source
                .import_records(target.context(), &CancellationToken::default())
                .map_err(conflict)?,
        )
    };
    if target.is_empty() {
        *target = source;
        return Ok(());
    }
    if source.is_subset_of(target).map_err(conflict)? {
        return Ok(());
    }
    if !Arc::make_mut(target).merge(&source).map_err(conflict)? {
        return Err(conflict(message));
    }
    Ok(())
}

fn subset<T: RemapDefinitions + Clone + PartialEq>(
    source: &DefinitionMap<T>,
    target: &DefinitionMap<T>,
) -> Result<bool, RuntimeError> {
    source
        .import_records(target.context(), &CancellationToken::default())
        .map_err(conflict)?
        .is_subset_of(target)
        .map_err(conflict)
}
