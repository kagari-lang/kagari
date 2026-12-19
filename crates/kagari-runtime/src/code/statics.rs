//! Stable storage and per-cell publication compatibility. Index assignment is
//! independent of the ordering of descriptors in a new package.
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    evidence::{
        Cell,
        code::{self, Body, Comparison},
    },
    program::{
        CompactProgram,
        contract::{BodyRole, Key, Static},
    },
    verify::VerifiedCompactProgram,
};
use kagari_exec::{
    exec_types::ConcreteFunctionIdentity, statics::StaticDescriptor, updates::UpdateError,
};
use rpds::{HashTrieMapSync, VectorSync};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use super::{BodyIndex, CodeLease, LinkError, Recipe, StagedProgram, StaticBinding, poll};

#[derive(Debug)]
pub(super) struct StaticSlots(HashTrieMapSync<Cell, u16>);

impl StaticSlots {
    pub(super) fn link(
        program: &CompactProgram,
        previous: Option<&StagedProgram>,
        cancel: &CancellationToken,
    ) -> Result<(Self, Box<[StaticBinding]>), LinkError> {
        let mut slots = HashTrieMapSync::default();
        let mut additions = Vec::new();
        let prefix = previous.map_or(0, |base| base.image.static_count());
        for module in &program.modules {
            for descriptor in &module.statics {
                poll(cancel)?;
                let contract = &descriptor.contract;
                if contract.supplier != module.identity {
                    continue;
                }
                let key = Cell::from(descriptor);
                let slot = if let Some((base, slot)) = previous.and_then(|base| {
                    base.reload
                        .static_slots
                        .0
                        .get(&key)
                        .map(|slot| (base, *slot))
                }) {
                    if base.image.static_contract(slot as usize) != contract {
                        return Err(LinkError::IncompatibleStatic(contract.declaration.clone()));
                    }
                    slot
                } else {
                    let slot = next_slot(prefix + additions.len())?;
                    additions
                        .try_reserve(1)
                        .map_err(|_| LinkError::Allocation("static additions"))?;
                    additions.push(StaticDescriptor {
                        contract: contract.clone(),
                        initializer: BodyIndex::from_wire(descriptor.initializer),
                    });
                    slot
                };
                slots.insert_mut(key, slot);
            }
        }
        if slots.size() != prefix + additions.len()
            && let Some(base) = previous
        {
            for (cell, &slot) in &base.reload.static_slots.0 {
                poll(cancel)?;
                if !slots.contains_key(cell) {
                    return Err(LinkError::IncompatibleStatic(
                        base.image
                            .static_contract(slot as usize)
                            .declaration
                            .clone(),
                    ));
                }
            }
        }
        Ok((Self(slots), additions.into_boxed_slice()))
    }

    #[cfg(any(test, feature = "patch-tests"))]
    pub(super) fn patch(
        program: &CompactProgram,
        base: &StagedProgram,
        cancel: &CancellationToken,
    ) -> Result<(Self, Vec<StaticBinding>), LinkError> {
        let inherited = &base.reload.static_slots.0;
        let mut slots = inherited.clone();
        let mut additions = Vec::new();
        for module in &program.modules {
            for cell in &module.statics {
                poll(cancel)?;
                let key = Cell::from(cell);
                if inherited.contains_key(&key) || cell.contract.supplier != module.identity {
                    continue;
                }
                let slot = {
                    let offset = base
                        .image
                        .static_count()
                        .checked_add(additions.len())
                        .ok_or(LinkError::StaticSlotLimit)?;
                    let slot = next_slot(offset)?;
                    additions
                        .try_reserve(1)
                        .map_err(|_| LinkError::Allocation("static additions"))?;
                    additions.push(StaticDescriptor {
                        contract: cell.contract.clone(),
                        initializer: BodyIndex::from_wire(cell.initializer),
                    });
                    slot
                };
                slots.insert_mut(key, slot);
            }
        }
        Ok((Self(slots), additions))
    }

    pub(super) fn slot(&self, cell: &Static) -> u16 {
        self.0[&Cell::from(cell)]
    }
}

/// A committed slot always names the first supplier, even in an actor born later.
pub(super) fn install<'a>(
    previous: Option<&StagedProgram>,
    additions: impl IntoIterator<Item = StaticBinding>,
    owner: impl Fn(BodyIndex) -> &'a Arc<CodeLease>,
    cancel: &CancellationToken,
) -> Result<VectorSync<StaticDescriptor<Recipe>>, LinkError> {
    let mut slots = previous
        .map(|base| base.image.statics.clone())
        .unwrap_or_default();
    for binding in additions {
        poll(cancel)?;
        slots.push_back_mut(StaticDescriptor {
            contract: binding.contract,
            initializer: Recipe::new(owner(binding.initializer), binding.initializer),
        });
    }
    Ok(slots)
}

fn next_slot(count: usize) -> Result<u16, LinkError> {
    u16::try_from(count).map_err(|_| LinkError::StaticSlotLimit)
}

#[derive(Debug, PartialEq, Eq)]
struct Commitment {
    initializer: ConcreteFunctionIdentity,
    direct: Vec<u8>,
    bindings: Vec<Key>,
}

#[derive(Debug)]
struct PublishedCell {
    recipe: Commitment,
    // None is module scope. Image-local children are checked by M4 on
    // their own image and can be replaced with the enclosing body.
    permitted: Option<HashSet<ConcreteFunctionIdentity>>,
}

#[derive(Debug, Default)]
pub(super) struct StaticReloadEvidence {
    reloadable: bool,
    recipes: HashMap<Cell, PublishedCell>,
    code: HashMap<ConcreteFunctionIdentity, Body>,
}

impl StaticReloadEvidence {
    pub(super) fn capture(
        product: &VerifiedCompactProgram,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let program = product.program();
        let Some(section) = &program.reload else {
            return Ok(Self::default());
        };
        let mut roots = Vec::new();
        let mut recipes = HashMap::new();
        for item in &section.recipes {
            cancel
                .check()
                .map_err(|cause| static_evidence_error(cause.into()))?;
            let slot = &program.modules[item.cell.owner.index()].statics[item.cell.index as usize];
            let initializer = program.functions[slot.initializer.index()].identity.clone();
            let permitted = if let Some(grants) = &slot.permitted {
                let mut published = HashSet::new();
                for id in grants {
                    cancel
                        .check()
                        .map_err(|cause| static_evidence_error(cause.into()))?;
                    let body = &program.functions[id.index()];
                    if matches!(body.role, BodyRole::Ordinary | BodyRole::Initializer) {
                        published.insert(body.identity.clone());
                    }
                }
                Some(published)
            } else {
                None
            };
            roots.push(slot.initializer);
            recipes.insert(
                Cell::from(slot),
                PublishedCell {
                    recipe: Commitment {
                        initializer,
                        direct: item.direct.clone(),
                        bindings: item.bindings.clone(),
                    },
                    permitted,
                },
            );
        }
        let code = code::lexical(product, roots, cancel).map_err(static_evidence_error)?;
        Ok(Self {
            reloadable: true,
            recipes,
            code,
        })
    }

    pub(super) fn check_reload(
        &self,
        previous: &Self,
        cancel: &CancellationToken,
    ) -> Result<(), LinkError> {
        if !self.reloadable || !previous.reloadable {
            return Err(LinkError::MissingReloadContract);
        }
        for (key, prior) in &previous.recipes {
            poll(cancel)?;
            let Some(current) = self.recipes.get(key) else {
                return Err(LinkError::IncompatibleStatic(key.declaration.clone()));
            };
            if current.permitted != prior.permitted {
                return Err(LinkError::IncompatibleStatic(key.declaration.clone()));
            }
            if current.recipe != prior.recipe {
                return Err(static_evidence_error(UpdateError::InitializerChange {
                    declaration: key.declaration.clone(),
                }));
            }
        }
        let mut comparison = Comparison::default();
        for (key, body) in &previous.code {
            poll(cancel)?;
            let same = match self.code.get(key) {
                Some(current) => comparison
                    .body(body, current, cancel)
                    .map_err(static_evidence_error)?,
                None => false,
            };
            if !same {
                let declaration = previous
                    .recipes
                    .iter()
                    .find(|(_, x)| x.recipe.initializer == *key)
                    .map_or_else(
                        || key.declaration.clone(),
                        |(cell, _)| cell.declaration.clone(),
                    );
                return Err(static_evidence_error(UpdateError::InitializerChange {
                    declaration,
                }));
            }
        }
        Ok(())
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
