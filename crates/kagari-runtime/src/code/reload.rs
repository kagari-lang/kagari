//! Directional publication compatibility, using only independently verified facts.
mod exports;

use std::collections::{HashMap, HashSet};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        ModuleIdentity,
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences},
    },
};
use kagari_bytecode::{program::CompactProgram, verify::VerifiedCompactProgram};
use kagari_exec::{
    decode_limits::MAX_TABLE_RECORDS,
    exec_types::{
        InterfaceTable, ModuleContract, PublicItem,
        named::{
            NamedContract, NamedDeclaration,
            correspondence::{
                DeclarationCorrespondence,
                normalization::{DefinitionNormalization, NormalizeDefinitions},
            },
        },
    },
    exports::ProgramExports,
    layout::storage::PackedEnums,
    updates::DemandEnvelope,
};
use kagari_types::ty::TyKind;

use super::{LineageReloadState, LinkError, StagedProgram, poll};

#[derive(Debug)]
pub(super) struct ReloadFacts {
    modules: Vec<(ModuleIdentity, ModuleContract)>,
    exports: ProgramExports,
}

impl ReloadFacts {
    pub(super) fn capture(
        program: &CompactProgram,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let mut modules = Vec::with_capacity(program.modules.len());
        for module in &program.modules {
            poll(cancel)?;
            let contract = &module.contract;
            // Import placement and foreign dependencies can change with a body.
            let contract = ModuleContract {
                named_declarations: contract.named_declarations.clone(),
                public_items: contract.public_items.clone(),
                private_types: contract.private_types.clone(),
                trait_contracts: contract.trait_contracts.clone(),
                native_declarations: contract.native_declarations.clone(),
                ..ModuleContract::default()
            };
            modules.push((module.identity.clone(), contract));
        }
        Ok(Self {
            modules,
            exports: program.exports.clone(),
        })
    }

    pub(super) fn exports(&self) -> &ProgramExports {
        &self.exports
    }

    pub(super) fn module_contract(&self, owner: &ModuleIdentity) -> Option<&ModuleContract> {
        self.modules
            .iter()
            .find_map(|(identity, contract)| (identity == owner).then_some(contract))
    }

    pub(super) fn implementation_headers(&self) -> impl Iterator<Item = &NamedDeclaration> {
        self.modules.iter().flat_map(|(_, contract)| {
            contract
                .named_declarations
                .iter()
                .filter(|record| matches!(record.contract, NamedContract::Implementation(_)))
        })
    }
}

/// A pair-specific projection, never an executable identity or an error ID.
/// Only IDs are imported so every consumer can use the same mapping without
/// retaining duplicates of the normalized contracts or re-importing headers.
#[derive(Default)]
pub(super) struct Projection(HashMap<DefinitionId, DefinitionId>);

struct References(Vec<DefinitionId>);

impl DefinitionReferences for References {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        for id in &self.0 {
            poll(cancel).map_err(|_| DefinitionReferenceError::Cancelled)?;
            visit(id)?;
        }
        Ok(())
    }
}

impl NormalizeDefinitions for References {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        Ok(Self(self.0.normalize_definitions(mapper)?))
    }
}

impl Projection {
    fn import(
        facts: &ReloadFacts,
        ids: HashSet<DefinitionId>,
        correspondence: &mut DeclarationCorrespondence,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let ids = References(ids.into_iter().collect());
        let mapped =
            correspondence.import(&ids, facts.implementation_headers().cloned(), cancel)?;
        Ok(Self(ids.0.into_iter().zip(mapped.0).collect()))
    }

    pub(super) fn normalize<T: NormalizeDefinitions>(
        &self,
        data: &T,
        cancel: &CancellationToken,
    ) -> Result<T, DefinitionReferenceError> {
        data.normalize_definitions(&mut DefinitionNormalization::new(
            &mut |id| {
                self.0
                    .get(id)
                    .cloned()
                    .ok_or(DefinitionReferenceError::InvalidContract)
            },
            cancel,
        ))
    }
}

pub(super) struct ReloadPlan {
    pub(super) previous: Projection,
    pub(super) candidate: Projection,
    pub(super) history: DemandEnvelope,
}

struct Inventory<'a> {
    ids: HashSet<DefinitionId>,
    cancel: &'a CancellationToken,
}

impl<'a> Inventory<'a> {
    fn new(facts: &ReloadFacts, cancel: &'a CancellationToken) -> Result<Self, LinkError> {
        let mut inventory = Self {
            ids: HashSet::new(),
            cancel,
        };
        for (_, contract) in &facts.modules {
            inventory.add(contract)?;
        }
        Ok(inventory)
    }

    fn add(&mut self, value: &impl DefinitionReferences) -> Result<(), LinkError> {
        let cancel = self.cancel;
        value.visit_definition_ids(&mut |id| self.insert(id), cancel)?;
        Ok(())
    }

    fn insert(&mut self, id: &DefinitionId) -> Result<(), DefinitionReferenceError> {
        if !self.ids.contains(id) {
            if self.ids.len() >= MAX_TABLE_RECORDS {
                return Err(DefinitionReferenceError::LimitExceeded);
            }
            self.ids.insert(id.clone());
        }
        Ok(())
    }
}

impl ReloadPlan {
    pub(super) fn new(
        base: Option<&StagedProgram>,
        candidate: &ReloadFacts,
        product: &VerifiedCompactProgram,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let program = product.program();
        let mut correspondence = DeclarationCorrespondence::new();
        let (previous, history) = if let Some(base) = base {
            let old = Self::previous_inventory(base, cancel)?;
            let previous =
                Projection::import(&base.reload.facts, old.ids, &mut correspondence, cancel)?;
            let history = base.reload.demands.import(&mut correspondence, cancel)?;
            (previous, history)
        } else {
            (Projection::default(), DemandEnvelope::default())
        };
        let mut new = Inventory::new(candidate, cancel)?;
        for (id, _) in product.packed_enums().templates() {
            poll(cancel)?;
            new.insert(id)?;
        }
        new.add(&program.update_evidence)?;
        for body in &program.functions {
            poll(cancel)?;
            if body.identity.named_declaration().is_some() {
                new.add(&body.identity)?;
                new.add(&body.signature)?;
            }
        }
        for module in &program.modules {
            poll(cancel)?;
            new.add(&module.structures)?;
            new.add(&module.enumerations)?;
            new.add(&module.native_imports)?;
            for table in &module.vtables {
                poll(cancel)?;
                new.add(&table.application)?;
            }
            for binding in &module.statics {
                new.add(&binding.contract)?;
            }
        }
        Ok(Self {
            previous,
            candidate: Projection::import(candidate, new.ids, &mut correspondence, cancel)?,
            history,
        })
    }

    /// Frozen public and private definitions preserve applications even
    /// when no operation in the successor constructs or accesses an array.
    /// Compare recipes by declaration so phantom arguments and the presence
    /// of a particular Native import cannot affect compatibility.
    pub(super) fn check_array_layouts(
        &self,
        previous: &PackedEnums,
        current: &PackedEnums,
        cancel: &CancellationToken,
    ) -> Result<(), LinkError> {
        let mut next = HashMap::new();
        for (id, template) in current.templates() {
            poll(cancel)?;
            let key = self.candidate.normalize(id, cancel)?;
            if next.insert(key, template).is_some() {
                return Err(LinkError::IncompatibleAggregateLayout(id.clone()));
            }
        }
        for (id, old) in previous.templates() {
            poll(cancel)?;
            let key = self.previous.normalize(id, cancel)?;
            if next.get(&key) != Some(&old) {
                return Err(LinkError::IncompatibleAggregateLayout(id.clone()));
            }
        }
        Ok(())
    }

    fn previous_inventory<'a>(
        base: &StagedProgram,
        cancel: &'a CancellationToken,
    ) -> Result<Inventory<'a>, LinkError> {
        let mut old = Inventory::new(&base.reload.facts, cancel)?;
        for (id, _) in base.image.code.packed_enums.templates() {
            poll(cancel)?;
            old.insert(id)?;
        }
        old.add(&base.reload.static_evidence)?;
        // Authors already belong to the named declaration inventory.
        for (_, body) in &base.reload.fixed_bodies.records {
            old.add(body)?;
        }
        for (identity, &slot) in &base.reload.slots {
            poll(cancel)?;
            old.add(identity)?;
            old.add(
                &base
                    .image
                    .function(slot)
                    .expect("installed named slot")
                    .signature,
            )?;
        }
        for binding in base.image.static_bindings() {
            old.add(&binding.contract)?;
        }
        old.add(&base.image.code.aggregates)?;
        old.add(&base.reload.interface_slots)?;
        for witness in base.reload.native_slots.witnesses() {
            old.add(witness)?;
        }
        Ok(old)
    }

    pub(super) fn equivalent<T: NormalizeDefinitions + PartialEq>(
        &self,
        old: &T,
        new: &T,
        cancel: &CancellationToken,
    ) -> Result<bool, LinkError> {
        Ok(self.previous.normalize(old, cancel)? == self.candidate.normalize(new, cancel)?)
    }

    pub(super) fn check(
        &self,
        installed: &LineageReloadState,
        candidate: &ReloadFacts,
        root: &ModuleIdentity,
        cancel: &CancellationToken,
    ) -> Result<(), LinkError> {
        let previous = &installed.facts;
        let old_contracts = normalized_modules(previous, &self.previous, cancel)?;
        let new_contracts = normalized_modules(candidate, &self.candidate, cancel)?;
        let old = modules(previous, &old_contracts);
        let new = modules(candidate, &new_contracts);
        for (identity, prior) in &previous.modules {
            poll(cancel)?;
            if !new.contains_key(identity) {
                return Err(LinkError::MissingModule(identity.clone()));
            }
            for record in &prior.named_declarations {
                poll(cancel)?;
                // Compact does not carry the indexed-body comparison seal.
                if record.ambiguous_local_body.is_some() {
                    return Err(LinkError::AmbiguousLocal(record.declaration.clone()));
                }
            }
        }
        let old_impls = trait_impls(&old_contracts, previous);
        let new_impls = trait_impls(&new_contracts, candidate);
        let old_types = nominal_types(&old, cancel)?;
        let new_types = nominal_types(&new, cancel)?;
        for (&declaration, &(record, original)) in &new_impls {
            poll(cancel)?;
            if !old_impls.contains_key(declaration) {
                let NamedContract::Implementation(header) = &record.contract else {
                    unreachable!()
                };
                let nominal = match header.receiver.kind() {
                    TyKind::Struct(ty) | TyKind::Enum(ty) | TyKind::NativeObject(ty) => {
                        Some(&ty.declaration)
                    }
                    TyKind::Host(id) => Some(id),
                    _ => None,
                };
                if nominal.is_none_or(|id| old_types.contains(id) || !new_types.contains(id)) {
                    return Err(LinkError::IncompatibleDeclaration(original.clone()));
                }
            }
        }
        let originals: HashMap<_, _> = candidate
            .modules
            .iter()
            .map(|(id, contract)| (id, contract))
            .collect();
        for (identity, original) in &previous.modules {
            poll(cancel)?;
            let prior = old[identity];
            let next = new[identity];
            let candidate_original = originals[identity];
            preserve(
                &prior.named_declarations,
                &next.named_declarations,
                &original.named_declarations,
                &candidate_original.named_declarations,
                |record| &record.declaration,
                cancel,
            )?;
            // A newly demanded application changes the executable inventory,
            // never the authored definitions of an installed library.
            if next.named_declarations.len() > prior.named_declarations.len()
                && installed
                    .native_bindings
                    .as_ref()
                    .is_some_and(|bindings| bindings.library_modules.contains(identity))
            {
                preserve(
                    &next.named_declarations,
                    &prior.named_declarations,
                    &candidate_original.named_declarations,
                    &original.named_declarations,
                    |record| &record.declaration,
                    cancel,
                )?;
            }
            preserve(
                &prior.private_types,
                &next.private_types,
                &original.private_types,
                &candidate_original.private_types,
                |record| &record.declaration,
                cancel,
            )?;
            preserve(
                &prior.trait_contracts,
                &next.trait_contracts,
                &original.trait_contracts,
                &candidate_original.trait_contracts,
                |record| &record.declaration,
                cancel,
            )?;
            preserve(
                &prior.native_declarations,
                &next.native_declarations,
                &original.native_declarations,
                &candidate_original.native_declarations,
                |record| &record.declaration,
                cancel,
            )?;
            preserve_public(identity, &prior.public_items, &next.public_items, cancel)?;
        }
        exports::check(
            root,
            &previous.exports,
            &candidate.exports,
            &old,
            &new,
            cancel,
        )
    }
}

fn modules<'a>(
    facts: &'a ReloadFacts,
    contracts: &'a [ModuleContract],
) -> HashMap<&'a ModuleIdentity, &'a ModuleContract> {
    facts
        .modules
        .iter()
        .zip(contracts)
        .map(|((id, _), contract)| (id, contract))
        .collect()
}

fn normalized_modules(
    facts: &ReloadFacts,
    projection: &Projection,
    cancel: &CancellationToken,
) -> Result<Vec<ModuleContract>, LinkError> {
    facts
        .modules
        .iter()
        .map(|(_, contract)| Ok(projection.normalize(contract, cancel)?))
        .collect()
}

fn trait_impls<'a>(
    contracts: &'a [ModuleContract],
    original: &'a ReloadFacts,
) -> HashMap<&'a DefinitionId, (&'a NamedDeclaration, &'a DefinitionId)> {
    contracts.iter().zip(&original.modules).flat_map(|(contract, (_, original))| {
        contract.named_declarations.iter().zip(&original.named_declarations)
    }).filter_map(|(record, original)| {
        matches!(&record.contract, NamedContract::Implementation(header) if header.trait_type.is_some())
            .then_some((&record.declaration, (record, &original.declaration)))
    }).collect()
}

fn nominal_types(
    modules: &HashMap<&ModuleIdentity, &ModuleContract>,
    cancel: &CancellationToken,
) -> Result<HashSet<DefinitionId>, LinkError> {
    let mut types = HashSet::new();
    for (&id, module) in modules {
        let root = DefinitionId::root(id.clone())
            .map_err(|_| DefinitionReferenceError::InvalidContract)?;
        for ty in &module.private_types {
            poll(cancel)?;
            types.insert(ty.declaration.clone());
        }
        for item in &module.public_items {
            poll(cancel)?;
            if let PublicItem::Type(ty) = item {
                types.insert(
                    root.child(ty.kind.definition_kind(), &ty.name, 0)
                        .map_err(|_| DefinitionReferenceError::InvalidContract)?,
                );
            }
        }
    }
    Ok(types)
}

fn preserve<T: PartialEq>(
    old: &[T],
    new: &[T],
    original_old: &[T],
    original_new: &[T],
    id: impl Fn(&T) -> &DefinitionId,
    cancel: &CancellationToken,
) -> Result<(), LinkError> {
    let mut index = HashMap::with_capacity(new.len());
    for (record, original) in new.iter().zip(original_new) {
        poll(cancel)?;
        let key = id(record);
        if index
            .insert(key, record)
            .is_some_and(|other| other != record)
        {
            return Err(LinkError::IncompatibleDeclaration(id(original).clone()));
        }
    }
    for (record, original) in old.iter().zip(original_old) {
        poll(cancel)?;
        if index.get(id(record)).copied() != Some(record) {
            return Err(LinkError::IncompatibleDeclaration(id(original).clone()));
        }
    }
    Ok(())
}

fn preserve_public(
    owner: &ModuleIdentity,
    old: &[PublicItem],
    new: &[PublicItem],
    cancel: &CancellationToken,
) -> Result<(), LinkError> {
    let mut ordinary = HashMap::new();
    let mut interfaces = HashMap::new();
    let mut inherent = HashMap::new();
    for item in new {
        poll(cancel)?;
        match item {
            PublicItem::InterfaceTable(table) => {
                interfaces.insert(&table.key, table.as_ref());
            }
            PublicItem::InherentTable(table) => {
                for method in &table.methods {
                    poll(cancel)?;
                    inherent.insert((&table.declaration, method.signature.name.as_str()), method);
                }
            }
            item => {
                ordinary.insert((item.category(), item.name()), item);
            }
        }
    }
    for item in old {
        poll(cancel)?;
        let preserved = match item {
            PublicItem::InterfaceTable(table) => match interfaces.get(&table.key) {
                Some(next) => interface_preserved(table, next, cancel)?,
                None => false,
            },
            PublicItem::InherentTable(table) => {
                let mut same = true;
                for method in &table.methods {
                    poll(cancel)?;
                    same &= inherent
                        .get(&(&table.declaration, method.signature.name.as_str()))
                        .copied()
                        == Some(method);
                }
                same
            }
            item => ordinary.get(&(item.category(), item.name())).copied() == Some(item),
        };
        if !preserved {
            return Err(LinkError::IncompatiblePublicContract(owner.clone()));
        }
    }
    Ok(())
}

fn interface_preserved(
    old: &InterfaceTable,
    new: &InterfaceTable,
    cancel: &CancellationToken,
) -> Result<bool, LinkError> {
    if !(old.associated_type_families == new.associated_type_families
        && old.associated_consts == new.associated_consts
        && old.generic_params == new.generic_params
        && old.bounds == new.bounds
        && old.trait_type == new.trait_type
        && old.for_type == new.for_type
        && old.methods.len() == new.methods.len()
        && old.method_origins == new.method_origins)
    {
        return Ok(false);
    }
    for method in &old.methods {
        poll(cancel)?;
        if !new.methods.contains(method) {
            return Ok(false);
        }
    }
    Ok(true)
}
