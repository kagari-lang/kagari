//! Pure monotonic binding identities support transactional staging. Actual values,
//! phases and attempts belong to managed cells, never this metadata directory.
use crate::{
    error::RuntimeError,
    frame::types::compatibility::TypeView,
    module::{
        ExecutableModule, InstallationId, ModuleStore, ModuleStoreInner, records::ModuleRecord,
        state::compatibility,
    },
};
use kagari_common::identity::definition::DefinitionId;
use std::collections::{HashMap, HashSet};

/// Monotonic within one runtime; IDs are never reused after retirement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(in crate::module) struct CellId(u64);

#[derive(Debug)]
pub(in crate::module) struct StaticBinding {
    /// Immutable type provenance, not an executable graph root.
    pub(in crate::module) owner: ExecutableModule,
    pub(in crate::module) slot: usize,
    pub(in crate::module) lineage: InstallationId,
}

impl ModuleStoreInner {
    /// Validate only this generation's indexed binding; never search history or cells.
    pub(in crate::module) fn bound_cell(
        &self,
        record: &ModuleRecord,
        slot: usize,
    ) -> Option<&StaticBinding> {
        if record.bindings.len() != record.module.bytecode.module_slots.len() {
            return None;
        }
        let expected = record.module.static_contracts.get(slot)?;
        let cell = self.cells.get(record.bindings.get(slot)?)?;
        cell.owner.bytecode.module_slots.get(cell.slot)?;
        if cell.lineage != record.static_lineage
            || cell.lineage != record.module.installation_id()
            || cell.owner.installation_id() != cell.lineage
            || cell.owner.static_contracts.get(cell.slot)? != expected
        {
            return None;
        }
        Some(cell)
    }

    pub(in crate::module) fn allocate_statics(
        &mut self,
        root: &ExecutableModule,
    ) -> Result<(), RuntimeError> {
        let mut bindings = HashMap::new();
        let mut pending = Vec::new();
        let mut next = self.next_cell;
        for owner in root.members() {
            for (slot, descriptor) in owner.bytecode.module_slots.iter().enumerate() {
                if descriptor.contract.supplier != owner.bytecode.identity {
                    continue;
                }
                if !TypeView::new(&descriptor.contract.ty, &owner, None).is_heap_type() {
                    return Err(RuntimeError::module_validation(
                        "static storage requires a durable semantic type",
                    ));
                }
                next = next
                    .checked_add(1)
                    .ok_or_else(|| RuntimeError::resource_limit("static identity space"))?;
                let id = CellId(next);
                if bindings
                    .insert(descriptor.contract.declaration.clone(), id)
                    .is_some()
                {
                    return Err(RuntimeError::module_validation(
                        "duplicate static declaration",
                    ));
                }
                pending.push((
                    id,
                    StaticBinding {
                        owner: owner.clone(),
                        slot,
                        lineage: root.installation_id(),
                    },
                ));
            }
        }
        let plans = root
            .members()
            .map(|owner| {
                let slots = owner
                    .bytecode
                    .module_slots
                    .iter()
                    .map(|descriptor| {
                        bindings
                            .get(&descriptor.contract.declaration)
                            .copied()
                            .ok_or_else(|| {
                                RuntimeError::module_validation("unlinked static supplier")
                            })
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                Ok((owner.key(), slots))
            })
            .collect::<Result<Vec<_>, RuntimeError>>()?;
        self.next_cell = next;
        self.cells.extend(pending);
        for (key, bindings) in plans {
            self.records.get_mut(&key).expect("staged member").bindings = bindings;
        }
        Ok(())
    }
}

impl ModuleStore {
    /// Build all replacement bindings before touching candidate records. Existing
    /// cells are only referenced: staging never executes or mutates their state.
    pub(crate) fn bind_static_reload(
        &self,
        baseline: &ExecutableModule,
        candidate: &ExecutableModule,
    ) -> Result<(), RuntimeError> {
        if baseline.registry_owner != candidate.registry_owner
            || baseline.installation_id() != candidate.installation_id()
        {
            return Err(RuntimeError::module_validation(
                "static reload requires the same installation",
            ));
        }
        let mut store = self
            .inner
            .try_borrow_mut()
            .map_err(|_| RuntimeError::module_validation("static store borrowed during staging"))?;
        let mut existing = HashMap::<DefinitionId, CellId>::new();
        for member in baseline.members() {
            let record = store
                .resolve(&member)
                .ok_or_else(|| RuntimeError::module_validation("reload baseline retired"))?;
            for (slot, contract) in member.static_contracts.iter().enumerate() {
                if contract.supplier == member.bytecode.identity {
                    store.bound_cell(record, slot).ok_or_else(|| {
                        RuntimeError::module_validation("invalid baseline static binding")
                    })?;
                    existing.insert(contract.declaration.clone(), record.bindings[slot]);
                }
            }
        }
        let mut remaining = existing.clone();
        let mut plans = Vec::new();
        for member in candidate.members() {
            let record = store
                .resolve(&member)
                .ok_or_else(|| RuntimeError::module_validation("reload candidate retired"))?;
            let mut bindings = record.bindings.clone();
            for (slot, contract) in member.static_contracts.iter().enumerate() {
                store.bound_cell(record, slot).ok_or_else(|| {
                    RuntimeError::module_validation("invalid candidate static binding")
                })?;
                if let Some(id) = existing.get(&contract.declaration) {
                    let cell = &store.cells[id];
                    let previous = &cell.owner.static_contracts[cell.slot];
                    if previous != contract
                        || !compatibility::compatible(&previous.ty, &cell.owner, &member)
                    {
                        return Err(RuntimeError::module_validation(
                            "incompatible persistent static storage contract",
                        ));
                    }
                    remaining.remove(&contract.declaration);
                    bindings[slot] = *id;
                }
            }
            plans.push((member.key(), bindings));
        }
        if !remaining.is_empty() {
            return Err(RuntimeError::module_validation(
                "persistent static deletion, rename or move",
            ));
        }
        // Both publications already belong to the same installation. Reuse cells
        // without changing their introducing publication or lazy initializer recipe.
        for (key, bindings) in plans {
            let record = store.records.get_mut(&key).expect("staged member");
            record.bindings = bindings;
        }
        // Superseded candidate-only allocations have no observable owners.
        let referenced = store
            .records
            .values()
            .flat_map(|record| record.bindings.iter().copied())
            .collect::<HashSet<_>>();
        store.cells.retain(|id, _| referenced.contains(id));
        Ok(())
    }
}
