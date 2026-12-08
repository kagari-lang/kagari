//! Public declaration evidence from ordinary verified bytecode, not native registrations.
use crate::{
    error::{RuntimeError, reason::CancellationReason},
    module::VerifiedProgram,
    native::catalog::{DeclarationCatalog, ownership::insert_contract, projection},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::{
    module::BytecodeModule,
    program::verified::{VerifiedBytecodeProgram, VerifiedProductIdentity},
};
#[cfg(any(test, feature = "legacy-test-support"))]
use kagari_exec::declarations::TypeDefKind;
use kagari_exec::{
    declarations::verify::trait_reference_valid,
    exec_types::{PublicItem, type_contract},
};
use kagari_types::language::binding::{future_declaration, option_declaration, result_declaration};
use std::{
    collections::{BTreeSet, HashSet},
    sync::Arc,
};

impl DeclarationCatalog {
    /// Project selected modules' public nominal contracts and Script trait impl ABIs for authoring.
    ///
    /// Use a verified program (or `VerifiedArtifact::bytecode()`), not editable ABI records.
    /// Selection is by package and lexical module path, not export spelling. Private items,
    /// free functions, bridges, host capabilities and re-exports never become providers.
    /// Dependencies retain their identities; select their owners too if needed for sealing.
    /// Reject missing, repeated or conflicting owners and public type/trait contracts that
    /// require native authority. No runtime, callback, Rust mapping or storage is installed.
    pub fn with_verified_modules<'a>(
        &self,
        program: &VerifiedBytecodeProgram,
        owners: impl IntoIterator<Item = &'a ModuleIdentity>,
    ) -> Result<Self, RuntimeError> {
        let mut pending = BTreeSet::new();
        for owner in owners {
            if !pending.insert(owner) {
                return Err(conflict(format!("repeated verified module: {owner}")));
            }
        }
        let public = projection::public_nominals(&program.program().modules);
        let mut projection = Self::default();
        for module in &program.program().modules {
            if !pending.remove(&module.identity) {
                continue;
            }
            projection.project_public(module, &public)?;
            Arc::make_mut(&mut projection.module_owners).insert(module.identity.clone());
            Arc::make_mut(&mut projection.authored)
                .insert(module.identity.clone(), program.product_identity());
        }
        if let Some(missing) = pending.first() {
            return Err(conflict(format!("missing verified module: {missing}")));
        }
        let mut combined = self.clone();
        combined.merge(&projection)?;
        Ok(combined)
    }

    /// Retain public source type evidence from the verified image behind the built-in
    /// provider catalog, without marking its Native registrations as authored requirements.
    #[cfg(any(test, feature = "legacy-test-support"))]
    pub(in crate::native) fn retain_builtin_source_types(
        &mut self,
        program: &VerifiedBytecodeProgram,
        providers: &BTreeSet<ModuleIdentity>,
    ) -> Result<(), RuntimeError> {
        for module in &program.program().modules {
            if !providers.contains(&module.identity) {
                continue;
            }
            let root = DefinitionId::root(module.identity.clone()).map_err(conflict)?;
            for item in &module.public_items {
                let PublicItem::Type(ty) = item else {
                    continue;
                };
                if !matches!(
                    ty.kind,
                    TypeDefKind::Struct | TypeDefKind::Enum | TypeDefKind::Native(_)
                ) {
                    continue;
                }
                if let Some(id) = projection::nominal(item, &root) {
                    if self.checked_type_reference(&id)?.header() != &ty.semantic() {
                        return Err(conflict(
                            "built-in source type differs from its verified contract",
                        ));
                    }
                    insert_contract(
                        &mut self.authored_types,
                        id,
                        program.product_identity(),
                        "conflicting built-in source type origin",
                    )?;
                }
            }
        }
        Ok(())
    }

    /// Add core value and Future schemas used by conversions and async execution.
    /// Linking has checked the reached owners. These partial records belong to
    /// this publication, never to the registry of installed Native providers.
    pub(crate) fn for_conversions(
        &self,
        program: &VerifiedProgram,
        cancel: &CancellationToken,
    ) -> Result<Self, RuntimeError> {
        let mut catalog = self.clone();
        for name in [
            option_declaration(),
            result_declaration(),
            future_declaration(),
        ] {
            if self.contains_module(name.module()) {
                continue;
            }
            let Some(module) = program
                .modules()
                .iter()
                .find(|m| &m.identity == name.module())
            else {
                continue;
            };
            cancel
                .check()
                .map_err(|_| RuntimeError::from(CancellationReason::ExecutionCancelled))?;
            let ty = type_contract(&module.identity, &module.public_items, &name)
                .ok_or_else(|| conflict("missing admitted public core type"))?;
            catalog.insert_type(name.clone(), ty.clone())?;
            Arc::make_mut(&mut catalog.authored)
                .insert(name.module().clone(), program.product_identity());
        }
        Ok(catalog)
    }

    fn project_public(
        &mut self,
        module: &BytecodeModule,
        public: &HashSet<DefinitionId>,
    ) -> Result<(), RuntimeError> {
        let root = DefinitionId::root(module.identity.clone()).map_err(conflict)?;
        let mut items = Vec::new();
        for item in &module.public_items {
            match item {
                PublicItem::InterfaceTable(table)
                    if projection::source_impl(table, public).map_err(conflict)? => {}
                _ if projection::nominal(item, &root).is_some() => {}
                PublicItem::Type(_) | PublicItem::Trait(_) => {
                    return Err(conflict(format!(
                        "verified public contract requires native authority: {}::{}",
                        module.identity,
                        item.name()
                    )));
                }
                _ => continue,
            }
            items.push(item.clone());
        }
        for item in items {
            match item {
                PublicItem::Type(ty) => {
                    let id = root
                        .child(ty.kind.definition_kind(), &ty.name, 0)
                        .map_err(conflict)?;
                    self.insert_type(id, ty)?;
                }
                PublicItem::Trait(tr) => {
                    let id = root
                        .child(DefinitionKind::Trait, &tr.name, 0)
                        .map_err(conflict)?;
                    self.insert(id, tr)?;
                }
                PublicItem::InterfaceTable(table) => {
                    insert_contract(
                        &mut self.source_impls,
                        table
                            .key
                            .authored()
                            .expect("projected authored table")
                            .clone(),
                        *table,
                        "conflicting authored implementation contracts",
                    )?;
                }
                _ => unreachable!("selected only authoring contracts"),
            }
        }
        Ok(())
    }

    /// Only independently projected public traits can become portable importer pins.
    pub(crate) fn is_source_requirement(
        &self,
        id: &DefinitionId,
        importer: &ModuleIdentity,
    ) -> bool {
        self.authored.contains_key(id.module())
            && self.traits.get(id).is_some_and(|contract| {
                trait_reference_valid(contract, id, importer, &CancellationToken::default())
            })
    }

    /// The verified product supplying this owner or requirement. This identifies the
    /// authoring input, not a signature of authorship or permission to call native code.
    pub fn authored_origin(&self, owner: &ModuleIdentity) -> Option<VerifiedProductIdentity> {
        self.authored.get(owner).copied()
    }

    /// Extract just the authored part of this view, retaining exact contract equality
    /// and origins. Partial dependency records never become full module providers.
    pub fn authored_contracts(&self) -> Self {
        let mut result = Self {
            authored: self.authored.clone(),
            authored_types: self.authored_types.clone(),
            source_impls: self.source_impls.clone(),
            ..Self::default()
        };
        if !self.authored.is_empty() || !self.authored_types.is_empty() {
            result.types = self.types.clone();
            Arc::make_mut(&mut result.types)
                .retain(|id, _| self.authored_type_origin(id).is_some());
        }
        if !self.authored.is_empty() {
            result.traits = self.traits.clone();
            Arc::make_mut(&mut result.traits)
                .retain(|path, _| self.authored.contains_key(path.module()));
            result.module_owners = Arc::new(
                self.module_owners
                    .iter()
                    .filter(|owner| self.authored.contains_key(*owner))
                    .cloned()
                    .collect(),
            );
        }
        result
    }

    pub(crate) fn nonempty_authored_contracts(&self) -> Option<Self> {
        (!self.authored.is_empty() || !self.authored_types.is_empty())
            .then(|| self.authored_contracts())
    }

    pub(crate) fn authored_owners(&self) -> impl Iterator<Item = &ModuleIdentity> {
        self.authored.keys()
    }

    pub(super) fn check_authored_origins(&self, other: &Self) -> Result<(), RuntimeError> {
        for (id, origin) in self.authored_types.iter() {
            match other.authored_type_origin(id) {
                Some(other_origin) if other_origin == *origin => {}
                None if !other.contains_module(id.module()) => {}
                _ => {
                    return Err(conflict(format!(
                        "conflicting verified source type origin: {id:?}"
                    )));
                }
            }
        }
        for (owner, origin) in self.authored.iter() {
            if other
                .authored
                .get(owner)
                .is_some_and(|other| other != origin)
                || (other.contains_module(owner) && !other.authored.contains_key(owner))
            {
                return Err(conflict(format!(
                    "conflicting verified/native module origin: {owner}"
                )));
            }
        }
        if !self.authored.is_empty() {
            // Even a partial native dependency catalog cannot add executable authority to a
            // verified owner. Source implementation tables are a distinct proof input.
            for id in other
                .implementations
                .keys()
                .chain(other.declarations.keys())
                .chain(other.host_fields.iter().map(|field| field.field()))
            {
                if self.authored.contains_key(id.module()) {
                    return Err(conflict(
                        "native implementation or binding in verified module",
                    ));
                }
            }
            // A reference in a native catalog can agree with a public item, but cannot
            // add a new verified declaration merely by naming a sibling.
            for path in other.traits.keys() {
                if self.authored.contains_key(path.module())
                    && !other.authored.contains_key(path.module())
                    && self.traits.get(path).is_none()
                {
                    return Err(conflict("unverified trait in verified module"));
                }
            }
            for path in other.types.keys() {
                if self.authored.contains_key(path.module())
                    && !other.authored.contains_key(path.module())
                    && self.types.get(path).is_none()
                {
                    return Err(conflict("unverified type in verified module"));
                }
            }
        }
        Ok(())
    }

    pub(super) fn is_authored_definition(&self, id: &DefinitionId) -> bool {
        self.authored.contains_key(id.module())
    }

    pub(super) fn retain_authored_origin(&mut self, source: &Self, id: &DefinitionId) {
        if let Some(origin) = source.authored_origin(id.module()) {
            Arc::make_mut(&mut self.authored).insert(id.module().clone(), origin);
        }
    }

    pub(super) fn authored_type_origin(
        &self,
        id: &DefinitionId,
    ) -> Option<VerifiedProductIdentity> {
        self.authored_types
            .get(id)
            .copied()
            .or_else(|| self.authored_origin(id.module()))
    }

    pub(super) fn retain_authored_type_origin(&mut self, source: &Self, id: &DefinitionId) {
        if let Some(origin) = source.authored_types.get(id) {
            Arc::make_mut(&mut self.authored_types).insert(id.clone(), *origin);
        } else {
            self.retain_authored_origin(source, id);
        }
    }

    pub(super) fn origins_satisfied_by(&self, supplied: &Self) -> Result<bool, RuntimeError> {
        if !self
            .authored
            .keys()
            .all(|owner| supplied.contains_module(owner) && supplied.authored.contains_key(owner))
        {
            return Ok(false);
        }
        // A separately compiled program can satisfy the same exact public contract.
        // Conversely, equal ABI from the wrong kind of provider is not sufficient.
        if !self.authored_types.keys().all(|id| {
            supplied.contains_module(id.module()) && supplied.authored_type_origin(id).is_some()
        }) || supplied
            .authored_types
            .keys()
            .any(|id| self.types.contains_key(id) && self.authored_type_origin(id).is_none())
        {
            return Ok(false);
        }
        if !supplied.authored.is_empty() {
            if self.module_owners.iter().any(|owner| {
                supplied.authored.contains_key(owner) && !self.authored.contains_key(owner)
            }) {
                return Ok(false);
            }
            for id in self
                .types
                .keys()
                .cloned()
                .chain(self.traits.keys().cloned())
            {
                let owner = id.module();
                if supplied.authored.contains_key(owner) && !self.authored.contains_key(owner) {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }
}

fn conflict(error: impl ToString) -> RuntimeError {
    RuntimeError::metadata_conflict(error.to_string())
}
