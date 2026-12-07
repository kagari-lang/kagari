use std::{
    collections::{HashMap, HashSet},
    mem,
};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences},
    },
};
use kagari_bytecode::compact::program::CompactProgram;
use kagari_exec::{
    statics::StaticDescriptor,
    updates::{
        BodyRecord, SourceRecord, StaticInitializer, UpdateEvidence,
        initializers::compare_initializers,
        limits::{Budget, UpdateError},
    },
};

use super::{
    BodyIndex, LinkError, StagedProgram, StaticBinding, poll,
    reload::{Projection, ReloadPlan},
};

/// Cold name index for the append-only supplier slots. Imports use the same slots.
#[derive(Debug)]
pub(super) struct StaticSlots(HashMap<DefinitionId, u16>);

impl StaticSlots {
    pub(super) fn link(
        program: &CompactProgram,
        previous: Option<&StagedProgram>,
        plan: Option<&ReloadPlan>,
        cancel: &CancellationToken,
    ) -> Result<(Self, Box<[StaticBinding]>), LinkError> {
        let mut slots = HashMap::new();
        let mut inherited = HashMap::new();
        let mut bindings = Vec::new();
        if let Some((base, plan)) = previous.zip(plan) {
            let old = base.image.static_bindings();
            bindings.resize_with(old.len(), || None);
            for (declaration, &slot) in &base.reload.static_slots.0 {
                poll(cancel)?;
                let key = plan.previous.normalize(declaration, cancel)?;
                if inherited.insert(key, usize::from(slot)).is_some() {
                    return Err(DefinitionReferenceError::InvalidContract.into());
                }
            }
        }
        for module in &program.modules {
            for descriptor in &module.statics {
                poll(cancel)?;
                let contract = &descriptor.contract;
                if contract.supplier != module.identity {
                    continue;
                }
                let declaration = &contract.declaration;
                let binding = StaticDescriptor {
                    contract: contract.clone(),
                    initializer: BodyIndex::from_wire(descriptor.initializer),
                };
                let slot = if let Some((base, plan)) = previous.zip(plan) {
                    let key = plan.candidate.normalize(declaration, cancel)?;
                    if let Some(&slot) = inherited.get(&key) {
                        let old = &base.image.static_bindings()[slot].contract;
                        if bindings[slot].is_some() || !plan.equivalent(old, contract, cancel)? {
                            return Err(LinkError::IncompatibleStatic(declaration.clone()));
                        }
                        bindings[slot] = Some(binding);
                        slot as u16
                    } else {
                        append(&mut bindings, binding)?
                    }
                } else {
                    append(&mut bindings, binding)?
                };
                slots.insert(declaration.clone(), slot);
            }
        }
        let installed = bindings
            .into_iter()
            .enumerate()
            .map(|(slot, binding)| {
                poll(cancel)?;
                binding.ok_or_else(|| {
                    LinkError::IncompatibleStatic(
                        previous.expect("inherited slot").image.static_bindings()[slot]
                            .contract
                            .declaration
                            .clone(),
                    )
                })
            })
            .collect::<Result<_, _>>()?;
        Ok((Self(slots), installed))
    }

    pub(super) fn slot(&self, declaration: &DefinitionId) -> u16 {
        self.0[declaration]
    }
}

fn append(
    bindings: &mut Vec<Option<StaticBinding>>,
    binding: StaticBinding,
) -> Result<u16, LinkError> {
    let slot = next_slot(bindings.len())?;
    bindings.push(Some(binding));
    Ok(slot)
}

fn next_slot(count: usize) -> Result<u16, LinkError> {
    u16::try_from(count).map_err(|_| LinkError::StaticSlotLimit)
}

/// Only the checked initializer inventory, source facts, and lexically owned
/// bodies are kept. Ordinary callees, demands, and source attachments are not
/// part of a recipe; their original evidence was already independently verified.
#[derive(Debug, Default)]
pub(super) struct StaticReloadEvidence {
    initializers: Vec<StaticInitializer>,
    sources: Vec<SourceRecord>,
    bodies: Vec<BodyRecord>,
}

impl StaticReloadEvidence {
    pub(super) fn take(
        evidence: &mut UpdateEvidence,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let source = mem::replace(evidence, source_free_empty());
        if source.initializers.is_empty() {
            return Ok(Self::default());
        }
        let mut recipes = Self::default();
        let mut declarations = HashSet::with_capacity(source.initializers.len());
        for initializer in &source.initializers {
            poll(cancel)?;
            declarations.insert(&initializer.declaration);
        }
        for record in source.sources {
            poll(cancel)?;
            if declarations.contains(&record.declaration) {
                recipes.sources.push(record);
            }
        }
        let mut owned = HashSet::new();
        for record in &recipes.sources {
            for body in &record.bodies {
                poll(cancel)?;
                owned.insert(body);
            }
        }
        for body in source.bodies {
            poll(cancel)?;
            if owned.contains(&body.requirement.origin) {
                recipes.bodies.push(body);
            }
        }
        recipes.initializers = source.initializers;
        Ok(recipes)
    }

    pub(super) fn check_reload(
        &self,
        previous: &Self,
        plan: &ReloadPlan,
        cancel: &CancellationToken,
    ) -> Result<(), LinkError> {
        if previous.initializers.is_empty() {
            return Ok(());
        }
        let old = previous.project(&plan.previous, cancel)?;
        let new = self.project(&plan.candidate, cancel)?;
        let mut budget = Budget::new(Default::default(), cancel).map_err(static_evidence_error)?;
        compare_initializers(&old, &new, &mut budget).map_err(|error| {
            if let UpdateError::InitializerChange { declaration } = &error
                && let Some(index) = old
                    .initializers
                    .iter()
                    .position(|recipe| &recipe.declaration == declaration)
            {
                return static_evidence_error(UpdateError::InitializerChange {
                    declaration: previous.initializers[index].declaration.clone(),
                });
            }
            static_evidence_error(error)
        })
    }

    fn project(
        &self,
        projection: &Projection,
        cancel: &CancellationToken,
    ) -> Result<UpdateEvidence, LinkError> {
        Ok(UpdateEvidence {
            initializers: projection.normalize(&self.initializers, cancel)?,
            sources: projection.normalize(&self.sources, cancel)?,
            bodies: projection.normalize(&self.bodies, cancel)?,
            ..source_free_empty()
        })
    }
}

impl DefinitionReferences for StaticReloadEvidence {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        self.initializers.visit_definition_ids(visit, cancel)?;
        self.sources.visit_definition_ids(visit, cancel)?;
        self.bodies.visit_definition_ids(visit, cancel)
    }
}

fn source_free_empty() -> UpdateEvidence {
    UpdateEvidence {
        source_manifest: None,
        sources: Vec::new(),
        bodies: Vec::new(),
        initializers: Vec::new(),
        targets: Vec::new(),
        selections: Vec::new(),
    }
}

fn static_evidence_error(error: UpdateError) -> LinkError {
    match error {
        UpdateError::Cancelled => LinkError::Cancelled,
        error => LinkError::InitializerEvidence(error),
    }
}

#[cfg(test)]
mod tests {
    use super::{LinkError, next_slot};

    #[test]
    fn last_addressable_static_slot_is_u16_max() {
        let last = usize::from(u16::MAX);
        assert_eq!(next_slot(last), Ok(u16::MAX));
        assert_eq!(next_slot(last + 1), Err(LinkError::StaticSlotLimit));
    }
}
